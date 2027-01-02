use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server_with};

const LIMIT: Duration = Duration::from_secs(20);
const MEMBERS: usize = 300_000;
const KEYS: usize = 200_000;
const ROUNDS: usize = 5;
const PONG: &[u8] = b"+PONG\r\n";

fn answer(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&[request(&words), request(&[b"PING"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(PONG) {
        reply.extend(connection.receive_exactly(1));
    }
    reply.truncate(reply.len() - PONG.len());
    String::from_utf8(reply).unwrap()
}

fn fill(connection: &mut Connection, script: &str, count: usize) {
    let count = count.to_string();
    let words = [b"EVAL", script.as_bytes(), b"1", b"large", count.as_bytes()];
    connection.send(&request(&words));
    connection.expect_reply_within(b"$-1\r\n", LIMIT);
}

fn wait_until_gone(connection: &mut Connection) {
    let start = Instant::now();
    while answer(connection, "DBSIZE") != ":0\r\n" {
        assert!(start.elapsed() < LIMIT, "the keys are still there");
    }
}

fn expect_noted(connection: &mut Connection) {
    let latest = answer(connection, "LATENCY LATEST");
    assert!(latest.contains("\r\nexpire-cycle\r\n"), "{latest}");
    let history = answer(connection, "LATENCY HISTORY expire-cycle");
    assert!(history.contains("\r\n*2\r\n:"), "{history}");
    run(connection, "LATENCY RESET expire-cycle", b":1\r\n");
}

#[test]
fn a_large_key_is_noted_when_it_is_no_longer_counted() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("large");
    run(connection, "CONFIG SET lazyfree-lazy-expire no", OK);
    run(connection, "CONFIG SET latency-monitor-threshold 1", OK);
    let script = "for first = 1, ARGV[1], 1000 do
            local members = {}
            for i = 1, 1000 do members[i] = 'member:' .. first + i - 1 end
            redis.call('SADD', KEYS[1], unpack(members))
        end";
    for _ in 0..ROUNDS {
        fill(connection, script, MEMBERS);
        run(connection, "PEXPIRE large 20", b":1\r\n");
        wait_until_gone(connection);
        expect_noted(connection);
    }
}

#[test]
fn many_small_keys_are_noted_when_they_are_no_longer_counted() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("many");
    run(connection, "CONFIG SET latency-monitor-threshold 1", OK);
    let script = "local time = redis.call('TIME')
        local ending = time[1] * 1000 + 1500
        for i = 1, ARGV[1] do redis.call('SET', 'key:' .. i, i, 'PXAT', ending) end";
    fill(connection, script, KEYS);
    wait_until_gone(connection);
    expect_noted(connection);
}
