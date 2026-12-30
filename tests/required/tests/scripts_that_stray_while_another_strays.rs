use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, OwnServer, exchange, get, request, run, start_server};

const LONGEST: Duration = Duration::from_secs(30);
const PAUSE: Duration = Duration::from_millis(150);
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

fn connect_served(server: &OwnServer) -> Connection {
    let mut client = server.connect("a straying script: ");
    client.send(&request(&[b"PING"]));
    client.expect_reply_within(b"+PONG\r\n", LONGEST);
    client
}

#[test]
fn a_script_waits_after_a_change_while_another_strays() {
    let server = start_server();
    let mut long = server.connect("a long script: ");
    run(&mut long, "CONFIG SET busy-reply-threshold 0", OK);
    exchange(&mut long, &eval(ADD, "one", "one"), b"$1\r\n2\r\n");
    exchange(&mut long, &eval(LONG_STRAYING, "busy", "0"), b":1\r\n");
    long.send(&eval(LONG_STRAYING, "busy", "0.8"));
    sleep(PAUSE);
    let mut straying = connect_served(&server);
    straying.send(&eval(ADD, "one", "busy"));
    long.expect_reply_within(b":2\r\n", LONGEST);
    straying.expect_reply_within(b"$1\r\n3\r\n", LONGEST);
    get(&mut long, b"one", b"$1\r\n3\r\n");
}
