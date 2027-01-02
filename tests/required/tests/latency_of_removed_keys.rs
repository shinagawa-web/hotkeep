use std::ops::Range;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server_with};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const PONG: &[u8] = b"+PONG\r\n";
const MEMBERS: usize = 300_000;
const KEYS: usize = 100_000;
const TOGETHER: usize = 1000;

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

fn expect_event(connection: &mut Connection, event: &str) {
    let start = Instant::now();
    while !answer(connection, "LATENCY LATEST").contains(event) {
        assert!(start.elapsed() < LIMIT, "{event} is not noted");
        sleep(PAUSE);
    }
}

fn fill_set(connection: &mut Connection, members: Range<usize>) {
    for start in members.step_by(TOGETHER) {
        let members = (start..start + TOGETHER).map(|number| format!("member:{number}"));
        let line = format!("SADD large {}", members.collect::<Vec<_>>().join(" "));
        run(connection, &line, format!(":{TOGETHER}\r\n").as_bytes());
    }
}

fn expire_large_set(connection: &mut Connection) {
    fill_set(connection, 0..MEMBERS);
    run(connection, "PEXPIRE large 20", b":1\r\n");
}

fn expect_no_samples(connection: &mut Connection, event: &str) {
    let error = format!("-ERR No samples available for event '{event}'\r\n");
    run(
        connection,
        &format!("LATENCY GRAPH {event}"),
        error.as_bytes(),
    );
    run(connection, &format!("LATENCY HISTORY {event}"), b"*0\r\n");
    run(connection, &format!("LATENCY RESET {event}"), b":0\r\n");
}

#[test]
fn the_time_of_expired_keys_is_noted() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("expired");
    run(connection, "CONFIG SET lazyfree-lazy-expire no", OK);
    expect_no_samples(connection, "expire-cycle");
    run(connection, "CONFIG SET latency-monitor-threshold 1", OK);
    expire_large_set(connection);
    expect_event(connection, "expire-cycle");
    let graph = answer(connection, "LATENCY GRAPH expire-cycle");
    assert!(graph.contains("\r\nexpire-cycle - high "), "{graph}");
    let history = answer(connection, "LATENCY HISTORY expire-cycle");
    assert!(history.contains("\r\n*2\r\n:"), "{history}");
    let advice = answer(connection, "LATENCY DOCTOR");
    assert!(advice.contains("expire-cycle"), "{advice}");
    // On a busy machine, a cycle with nothing to do may take a millisecond too.
    run(connection, "CONFIG SET latency-monitor-threshold 0", OK);
    run(connection, "LATENCY RESET other", b":0\r\n");
    run(connection, "LATENCY RESET expire-cycle other", b":1\r\n");
    expect_no_samples(connection, "expire-cycle");
}

#[test]
fn nothing_is_noted_without_a_threshold() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("unnoted");
    run(connection, "CONFIG SET lazyfree-lazy-expire no", OK);
    expire_large_set(connection);
    let start = Instant::now();
    while answer(connection, "DBSIZE") != ":0\r\n" {
        assert!(start.elapsed() < LIMIT, "the key is still there");
        sleep(PAUSE);
    }
    run(connection, "LATENCY LATEST", b"*0\r\n");
    run(connection, "LATENCY RESET", b":0\r\n");
}

#[test]
fn the_time_of_evicted_keys_is_noted() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("evicted");
    // Valkey notes long evictions only with these, hotkeep does not know them.
    answer(connection, "CONFIG SET lazyfree-lazy-eviction no");
    answer(connection, "CONFIG SET maxmemory-eviction-tenacity 100");
    run(connection, "CONFIG SET maxmemory-policy allkeys-lru", OK);
    fill_set(connection, 0..MEMBERS);
    for start in (0..KEYS).step_by(TOGETHER) {
        let pairs = (start..start + TOGETHER).map(|number| format!("key:{number} value"));
        let line = format!("MSET {}", pairs.collect::<Vec<_>>().join(" "));
        run(connection, &line, OK);
    }
    run(connection, "CONFIG SET latency-monitor-threshold 1", OK);
    run(connection, "CONFIG SET maxmemory 1mb", OK);
    answer(connection, "SET other 1");
    for event in ["eviction-cycle", "eviction-del"] {
        expect_event(connection, event);
    }
}

#[test]
fn lazyfree_lazy_expire_is_a_setting() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("setting");
    for (given, kept) in [("no", "no"), ("YES", "yes"), ("No", "no"), ("yes", "yes")] {
        run(
            connection,
            &format!("CONFIG SET lazyfree-lazy-expire {given}"),
            OK,
        );
        let wanted = format!(
            "*2\r\n$20\r\nlazyfree-lazy-expire\r\n${}\r\n{kept}\r\n",
            kept.len()
        );
        run(
            connection,
            "CONFIG GET lazyfree-lazy-expire",
            wanted.as_bytes(),
        );
    }
    let error = b"-ERR CONFIG SET failed (possibly related to argument \
        'lazyfree-lazy-expire') - argument must be 'yes' or 'no'\r\n";
    run(connection, "CONFIG SET lazyfree-lazy-expire 1", error);
}
