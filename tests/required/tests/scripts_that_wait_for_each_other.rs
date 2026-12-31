use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, OwnServer, exchange, get, request, run, start_server};

const LONGEST: Duration = Duration::from_secs(30);
const PAUSE: Duration = Duration::from_millis(150);
const WORK: &str = "redis.call('INCR', KEYS[1]) \
    local start = os.clock() while os.clock() - start < tonumber(ARGV[2]) do end \
    return redis.call('INCR', ARGV[1])";
const HOLD: &str = "local start = os.clock() while os.clock() - start < tonumber(ARGV[2]) do end \
    return redis.call('INCR', KEYS[1])";
const HIDE: &str = "local seen = redis.pcall('GET', ARGV[1]) redis.pcall('INCR', KEYS[1]) \
    return type(seen) == 'table' and seen.err or seen";

fn eval(script: &str, key: &str, other: &str, time: &str) -> Vec<u8> {
    request(&[
        b"EVAL",
        script.as_bytes(),
        b"1",
        key.as_bytes(),
        other.as_bytes(),
        time.as_bytes(),
    ])
}

fn connect_served(server: &OwnServer) -> Connection {
    let mut client = server.connect("a second script: ");
    client.send(&request(&[b"PING"]));
    client.expect_reply_within(b"+PONG\r\n", LONGEST);
    client
}

fn start_patient_server() -> (OwnServer, Connection) {
    let server = start_server();
    let mut client = server.connect("a first script: ");
    run(&mut client, "CONFIG SET busy-reply-threshold 0", OK);
    (server, client)
}

#[test]
fn two_scripts_that_changed_keys_wait_for_keys_of_each_other() {
    let (server, mut first) = start_patient_server();
    let other = format!("local other {WORK}");
    exchange(&mut first, &eval(WORK, "one", "one", "0"), b":2\r\n");
    exchange(&mut first, &eval(&other, "two", "three", "0"), b":1\r\n");
    first.send(&eval(WORK, "one", "two", "0.8"));
    sleep(PAUSE);
    let mut second = connect_served(&server);
    second.send(&eval(&other, "two", "one", "0.3"));
    first.expect_reply_within(b":2\r\n", LONGEST);
    second.expect_reply_within(b":4\r\n", LONGEST);
    get(&mut first, b"one", b"$1\r\n4\r\n");
    get(&mut first, b"two", b"$1\r\n3\r\n");
}

#[test]
fn a_script_that_hides_errors_never_sees_a_busy_key() {
    let (server, mut first) = start_patient_server();
    exchange(&mut first, &eval(HOLD, "busy", "", "0"), b":1\r\n");
    exchange(&mut first, &eval(HIDE, "one", "one", ""), b"$-1\r\n");
    first.send(&eval(HOLD, "busy", "", "0.8"));
    sleep(PAUSE);
    let mut second = connect_served(&server);
    second.send(&eval(HIDE, "one", "busy", ""));
    first.expect_reply_within(b":2\r\n", LONGEST);
    second.expect_reply_within(b"$1\r\n2\r\n", LONGEST);
    get(&mut first, b"one", b"$1\r\n2\r\n");
}
