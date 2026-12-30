use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, bulk, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ONE: &[u8] = b":1\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const FOLLOW: &str = "REPLICAOF 127.0.0.1 1";
const RUN_AND_REJECTED: &str = "for i = 1, 3 do redis.call('GET', KEYS[1]) end \
    redis.pcall('GET') redis.pcall('LLEN', KEYS[1]) redis.pcall('STRLEN') \
    redis.call('OBJECT', 'ENCODING', KEYS[1]) return 1";

fn read_line(connection: &mut Connection) -> String {
    let mut line = String::new();
    while !line.ends_with("\r\n") {
        line.push(connection.receive_exactly(1)[0].into());
    }
    line.trim_end().into()
}

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn information(connection: &mut Connection, line: &str) -> String {
    send(connection, line);
    let start = read_line(connection);
    let length = start.strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn fail(connection: &mut Connection, line: &str, start: &str) {
    send(connection, line);
    let reply = read_line(connection);
    assert!(reply.starts_with(start), "{line}: {reply}");
}

fn read_histogram(connection: &mut Connection) -> (String, u64) {
    let [_, name, _, _, _, calls, _, _, size] = [(); 9].map(|()| read_line(connection));
    let size = size[1..].parse::<usize>().unwrap();
    let last = (0..size).map(|_| read_line(connection)).last();
    assert_eq!(last.as_ref(), Some(&calls), "{name}");
    (name, calls[1..].parse().unwrap())
}

fn expect_timed(connection: &mut Connection, names: &str, expected: &[(&str, u64)]) {
    send(connection, &format!("LATENCY HISTOGRAM {names}"));
    let count = read_line(connection)[1..].parse::<usize>().unwrap() / 2;
    let mut found: Vec<_> = (0..count).map(|_| read_histogram(connection)).collect();
    found.sort();
    let expected = expected.iter();
    let expected: Vec<_> = expected
        .map(|(name, calls)| (name.to_string(), *calls))
        .collect();
    assert_eq!(found, expected, "{names}");
}

fn expect_counts(connection: &mut Connection, name: &str, [calls, rejected, failed]: [u64; 3]) {
    let text = information(connection, "INFO commandstats");
    let start = format!("cmdstat_{name}:calls={calls},");
    let end = format!(",rejected_calls={rejected},failed_calls={failed}");
    let mut lines = text.lines();
    let is_found = lines.any(|line| line.starts_with(&start) && line.ends_with(&end));
    assert!(is_found, "{start} {end}: {text}");
}

fn start_and_reset() -> (OwnServer, Connection) {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "SET key v", OK);
    run(&mut connection, "CONFIG RESETSTAT", OK);
    (server, connection)
}

fn call_and_queue(connection: &mut Connection) {
    run(connection, "GET key", &bulk(b"v"));
    run(connection, "STRLEN key", ONE);
    run(connection, "MULTI", OK);
    for line in ["GET key", "GET key", "STRLEN key", "TYPE key"] {
        run(connection, line, QUEUED);
    }
}

fn wait_until_blocked(connection: &mut Connection) {
    let deadline = Instant::now() + LIMIT;
    while !information(connection, "INFO clients").contains("\r\nblocked_clients:1\r\n") {
        assert!(Instant::now() < deadline, "the client does not wait");
    }
}

#[test]
fn discarded_commands_are_not_timed() {
    let (_server, mut connection) = start_and_reset();
    let connection = &mut connection;
    call_and_queue(connection);
    run(connection, "DISCARD", OK);
    expect_timed(connection, "get strlen type", &[("get", 1), ("strlen", 1)]);
}

#[test]
fn commands_of_a_transaction_are_timed_when_they_run() {
    let (server, mut connection) = start_and_reset();
    let connection = &mut connection;
    let other = &mut server.connect("");
    call_and_queue(connection);
    expect_timed(other, "get strlen type", &[("get", 1), ("strlen", 1)]);
    run(connection, "LLEN key", QUEUED);
    send(connection, "EXEC");
    connection.expect_reply(b"*5\r\n$1\r\nv\r\n$1\r\nv\r\n:1\r\n+string\r\n");
    connection.expect_reply(WRONG_TYPE);
    let timed = [("get", 3), ("llen", 1), ("strlen", 2), ("type", 1)];
    expect_timed(other, "get llen strlen type", &timed);
}

#[test]
fn commands_of_a_transaction_that_does_not_run_are_not_timed() {
    let (server, mut connection) = start_and_reset();
    let connection = &mut connection;
    let other = &mut server.connect("");
    run(connection, "WATCH key", OK);
    call_and_queue(connection);
    run(other, "SET key w", OK);
    run(connection, "EXEC", b"*-1\r\n");
    let timed = [("exec", 1), ("get", 1), ("strlen", 1)];
    expect_timed(connection, "exec get strlen type", &timed);
}

#[test]
fn scripts_time_the_calls_that_are_not_rejected() {
    let (_server, mut connection) = start_and_reset();
    let connection = &mut connection;
    let script = request(&[b"EVAL", RUN_AND_REJECTED.as_bytes(), b"1", b"key"]);
    for count in 1..3 {
        connection.send(&script);
        connection.expect_reply(ONE);
        let timed = [
            ("eval", count),
            ("get", 3 * count),
            ("llen", count),
            ("object|encoding", count),
        ];
        expect_timed(connection, "eval get llen strlen object", &timed);
    }
    expect_counts(connection, "get", [6, 2, 0]);
    expect_counts(connection, "llen", [2, 0, 2]);
}

#[test]
fn the_calls_of_scripts_have_percentiles() {
    let (_server, mut connection) = start_and_reset();
    let connection = &mut connection;
    connection.send(&request(&[
        b"EVAL",
        RUN_AND_REJECTED.as_bytes(),
        b"1",
        b"key",
    ]));
    connection.expect_reply(ONE);
    let text = information(connection, "INFO latencystats");
    for (name, is_shown) in [("get", true), ("llen", true), ("strlen", false)] {
        let start = format!("latency_percentiles_usec_{name}:p50=");
        assert_eq!(text.contains(&start), is_shown, "{name}: {text}");
    }
}

#[test]
fn scripts_and_functions_in_transactions_time_their_calls() {
    let (_server, mut connection) = start_and_reset();
    let connection = &mut connection;
    let library = b"#!lua name=times\nredis.register_function('look', \
        function(keys) return redis.call('STRLEN', keys[1]) end)";
    connection.send(&request(&[b"FUNCTION", b"LOAD", library]));
    connection.expect_reply(&bulk(b"times"));
    run(connection, "MULTI", OK);
    connection.send(&request(&[
        b"EVAL",
        RUN_AND_REJECTED.as_bytes(),
        b"1",
        b"key",
    ]));
    connection.expect_reply(QUEUED);
    run(connection, "FCALL look 1 key", QUEUED);
    run(connection, "GET key", QUEUED);
    run(connection, "EXEC", b"*3\r\n:1\r\n:1\r\n$1\r\nv\r\n");
    let timed = [("eval", 1), ("fcall", 1), ("get", 4), ("strlen", 1)];
    expect_timed(connection, "eval fcall get strlen", &timed);
}

#[test]
fn exec_without_memory_for_its_writes_is_rejected() {
    let (server, mut connection) = start_and_reset();
    let connection = &mut connection;
    let other = &mut server.connect("");
    run(connection, "MULTI", OK);
    run(connection, "SET key w", QUEUED);
    run(connection, "GET key", QUEUED);
    run(other, "CONFIG SET maxmemory-policy noeviction", OK);
    run(other, "CONFIG SET maxmemory 1", OK);
    fail(connection, "EXEC", "-EXECABORT ");
    expect_counts(other, "exec", [0, 1, 0]);
    expect_timed(other, "exec get set", &[]);
}

#[test]
fn exec_with_writes_on_a_replica_is_rejected() {
    let (server, mut connection) = start_and_reset();
    let connection = &mut connection;
    let other = &mut server.connect("");
    let [third, fourth] = &mut [(); 2].map(|()| server.connect(""));
    for client in [&mut *connection, third] {
        run(client, "MULTI", OK);
        run(client, "SET key w", QUEUED);
    }
    fail(third, "NOPE", "-ERR ");
    run(fourth, "MULTI", OK);
    run(fourth, "GET no", QUEUED);
    run(other, FOLLOW, OK);
    fail(connection, "EXEC", "-EXECABORT ");
    expect_counts(other, "exec", [0, 1, 0]);
    fail(third, "EXEC", "-EXECABORT ");
    expect_counts(other, "exec", [1, 1, 1]);
    run(fourth, "EXEC", &[b"*1\r\n", MISSING].concat());
    expect_counts(other, "exec", [2, 1, 1]);
    expect_timed(other, "exec get set", &[("exec", 2), ("get", 1)]);
}

#[test]
fn a_waiting_call_ended_by_a_change_of_role_is_rejected() {
    let (server, mut connection) = start_and_reset();
    let connection = &mut connection;
    let waiting = &mut server.connect("");
    send(waiting, "BLPOP list 0");
    wait_until_blocked(connection);
    run(connection, FOLLOW, OK);
    let reply = read_line(waiting);
    assert!(reply.starts_with("-UNBLOCKED "), "{reply}");
    expect_counts(connection, "blpop", [1, 1, 0]);
    expect_timed(connection, "blpop", &[("blpop", 1)]);
}
