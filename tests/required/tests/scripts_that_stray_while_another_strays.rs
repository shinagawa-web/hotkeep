use std::thread::sleep;
use std::time::Duration;
use support::{Connection, exchange, get, request, start_server};

const CHOICE: usize = 16;
const PAUSE: Duration = Duration::from_millis(250);
const LONG_STRAYING: &str = "local first = redis.call('INCR', KEYS[1] .. ':meta') \
    local start = os.clock() while os.clock() - start < tonumber(ARGV[1]) do end \
    return redis.call('INCR', KEYS[1])";
const ADD: &str = "for _, key in ipairs({KEYS[1], ARGV[1]}) do redis.call('INCR', key) end \
    return redis.call('GET', ARGV[1])";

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

#[test]
fn a_script_waits_after_a_change_while_another_strays() {
    let server = start_server();
    let mut long = server.connect("a long script: ");
    let clients = (0..CHOICE).map(|number| server.connect(&format!("client {number}: ")));
    let mut clients: Vec<_> = clients.collect();
    exchange(&mut long, &eval(ADD, "one", "one"), b"$1\r\n2\r\n");
    exchange(&mut long, &eval(LONG_STRAYING, "busy", "0"), b":1\r\n");
    long.send(&eval(LONG_STRAYING, "busy", "1.5"));
    sleep(PAUSE);
    let mut straying = find_served(&mut clients);
    straying.send(&eval(ADD, "one", "busy"));
    long.expect_reply(b":2\r\n");
    straying.expect_reply(b"$1\r\n3\r\n");
    get(&mut long, b"one", b"$1\r\n3\r\n");
}
