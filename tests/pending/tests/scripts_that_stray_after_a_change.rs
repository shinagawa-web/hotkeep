use std::thread::sleep;
use std::time::Duration;
use support::{Connection, exchange, get, request, start_server};

const CHOICE: usize = 16;
const PAUSE: Duration = Duration::from_millis(250);
const LONG: &str = "local start = os.clock() while os.clock() - start < tonumber(ARGV[1]) do end \
    return redis.call('INCR', KEYS[1])";
const ADD: &str = "for _, key in ipairs({KEYS[1], ARGV[1]}) do redis.call('INCR', key) end \
    return redis.call('GET', ARGV[1])";
const TELL: &str = "redis.call('PUBLISH', 'news', 'text') return redis.call('GET', ARGV[1])";

fn eval(script: &str, key: &str, value: &str) -> Vec<u8> {
    request(&[
        b"EVAL",
        script.as_bytes(),
        b"1",
        key.as_bytes(),
        value.as_bytes(),
    ])
}

fn find_served(clients: &mut Vec<Connection>) -> Connection {
    for client in clients.iter_mut() {
        client.send(&request(&[b"ECHO", b"served"]));
    }
    loop {
        for place in 0..clients.len() {
            let (reply, _) = clients[place].receive_for(Duration::from_millis(10));
            if String::from_utf8_lossy(&reply).contains("served") {
                return clients.remove(place);
            }
        }
    }
}

fn stray(script: &str, reply: &[u8], count: &[u8]) {
    let server = start_server();
    let mut long = server.connect("a long script: ");
    let mut listener = server.connect("a listener: ");
    let clients = (0..CHOICE).map(|number| server.connect(&format!("client {number}: ")));
    let mut clients: Vec<_> = clients.collect();
    exchange(&mut long, &eval(script, "one", "one"), reply);
    exchange(&mut long, &eval(LONG, "busy", "0"), b":1\r\n");
    let joined = b"*3\r\n$9\r\nsubscribe\r\n$4\r\nnews\r\n:1\r\n";
    exchange(&mut listener, &request(&[b"SUBSCRIBE", b"news"]), joined);
    long.send(&eval(LONG, "busy", "1.5"));
    sleep(PAUSE);
    let mut straying = find_served(&mut clients);
    straying.send(&eval(script, "one", "busy"));
    long.expect_reply(b":2\r\n");
    straying.expect_reply(count);
    if script == TELL {
        listener.expect_reply(b"*3\r\n$7\r\nmessage\r\n$4\r\nnews\r\n$4\r\ntext\r\n");
    } else {
        get(&mut long, b"one", b"$1\r\n3\r\n");
    }
    listener.expect_nothing_more();
}

#[test]
fn a_script_waits_for_another_key_after_a_change() {
    stray(ADD, b"$1\r\n2\r\n", b"$1\r\n3\r\n");
}

#[test]
fn a_script_that_strays_after_a_message_sends_it_once() {
    stray(TELL, b"$-1\r\n", b"$1\r\n2\r\n");
}
