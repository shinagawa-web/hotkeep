use std::thread::sleep;
use std::time::Duration;

use support::{OK, array, request, run, start_server};

const FILL: &str = "for step = 1, 30000000 do end
    redis.call('SELECT', 5)
    for number = 1, 300 do redis.call('SET', KEYS[1] .. number, ARGV[1]) end
    return redis.status_reply('OK')";
const PAUSE: Duration = Duration::from_millis(50);
const SIZE: usize = 1000;

#[test]
fn a_limit_counts_a_database_that_a_script_opens() {
    let server = start_server();
    let [mut first, mut second] = ["first: ", "second: "].map(|name| server.connect(name));
    run(&mut second, "CONFIG SET maxmemory-policy allkeys-lru", OK);
    run(&mut second, "SET kept value", OK);
    first.send(&request(&[
        b"EVAL",
        FILL.as_bytes(),
        b"1",
        b"key",
        &[b'v'; SIZE],
    ]));
    sleep(PAUSE);
    run(&mut second, "CONFIG SET maxmemory 50mb", OK);
    first.expect_reply(OK);
    run(&mut second, "SELECT 5", OK);
    run(&mut second, "DBSIZE", b":300\r\n");
    run(&mut second, "FLUSHDB", OK);
    run(&mut second, "SELECT 0", OK);
    run(&mut second, "SET other value", OK);
    run(&mut second, "MGET kept other", &array(&["value"; 2]));
}
