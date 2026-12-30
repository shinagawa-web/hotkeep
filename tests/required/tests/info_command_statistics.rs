use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, bulk, exchange, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ONE: &[u8] = b":1\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const RESET: (&str, [u64; 3]) = ("config|resetstat", [1, 0, 0]);

type Calls<'a> = &'a [(&'a str, [u64; 3])];
type Errors<'a> = &'a [(&'a str, u64)];

fn read_line(connection: &mut Connection) -> String {
    let mut line = String::new();
    while !line.ends_with("\r\n") {
        line.push(connection.receive_exactly(1)[0].into());
    }
    line.trim_end().into()
}

fn read_text(connection: &mut Connection) -> String {
    let line = read_line(connection);
    let length = line.strip_prefix('$').expect(&line).parse().unwrap();
    let text = connection.receive_exactly(length);
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn information(connection: &mut Connection, line: &str) -> String {
    send(connection, line);
    read_text(connection)
}

fn fail(connection: &mut Connection, line: &str) {
    send(connection, line);
    let reply = read_line(connection);
    assert!(reply.starts_with('-'), "{line}: {reply}");
}

fn evaluate(connection: &mut Connection, script: &str) -> String {
    connection.send(&request(&[b"EVAL", script.as_bytes(), b"1", b"key"]));
    read_line(connection)
}

fn read_calls(line: &str) -> (String, [u64; 3]) {
    let (name, fields) = line.split_once(':').expect(line);
    let name = name.strip_prefix("cmdstat_").expect(line);
    let fields: Vec<_> = fields
        .split(',')
        .map(|field| field.split_once('=').expect(line))
        .collect();
    let names: Vec<_> = fields.iter().map(|(name, _)| *name).collect();
    let expected = [
        "calls",
        "usec",
        "usec_per_call",
        "rejected_calls",
        "failed_calls",
    ];
    assert_eq!(names, expected, "{line}");
    let number = |place: usize| fields[place].1.parse::<u64>().expect(line);
    number(1);
    let (whole, decimals) = fields[2].1.split_once('.').expect(line);
    whole.parse::<u64>().expect(line);
    assert_eq!(decimals.len(), 2, "{line}");
    decimals.parse::<u64>().expect(line);
    (name.into(), [number(0), number(3), number(4)])
}

fn check_calls(connection: &mut Connection, expected: Calls) {
    let text = information(connection, "INFO commandstats");
    let lines = text.strip_prefix("# Commandstats\r\n").expect(&text);
    let mut found: Vec<_> = lines.lines().map(read_calls).collect();
    found.sort();
    let expected = expected.iter().chain([&RESET]);
    let mut expected: Vec<_> = expected
        .map(|(name, counts)| (name.to_string(), *counts))
        .collect();
    expected.sort();
    assert_eq!(found, expected);
}

fn check_errors(connection: &mut Connection, expected: Errors) {
    let text = information(connection, "INFO errorstats");
    let lines = text.strip_prefix("# Errorstats\r\n").expect(&text);
    let mut found: Vec<_> = lines.lines().collect();
    found.sort();
    let lines = expected.iter();
    let lines = lines.map(|(word, count)| format!("errorstat_{word}:count={count}"));
    assert_eq!(found, lines.collect::<Vec<_>>());
    check_total(connection, expected.iter().map(|(_, count)| count).sum());
}

fn check_total(connection: &mut Connection, expected: u64) {
    let text = information(connection, "INFO stats");
    let line = format!("\r\ntotal_error_replies:{expected}\r\n");
    assert!(text.contains(&line), "not {expected}: {text}");
}

fn check(connection: &mut Connection, calls: Calls, errors: Errors) {
    check_calls(connection, calls);
    check_errors(connection, errors);
    run(connection, "CONFIG RESETSTAT", OK);
}

#[test]
fn calls_are_counted_for_each_command() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "CONFIG RESETSTAT", OK);
    check(connection, &[], &[]);
    run(connection, "SET key v", OK);
    run(connection, "get key", &bulk(b"v"));
    run(connection, "GET key", &bulk(b"v"));
    run(connection, "GeT no", MISSING);
    run(connection, "STRLEN key", ONE);
    run(connection, "MGET key", b"*1\r\n$1\r\nv\r\n");
    run(connection, "WATCH key", OK);
    run(connection, "UNWATCH", OK);
    let calls = [
        ("set", [1, 0, 0]),
        ("get", [3, 0, 0]),
        ("strlen", [1, 0, 0]),
        ("mget", [1, 0, 0]),
        ("watch", [1, 0, 0]),
        ("unwatch", [1, 0, 0]),
    ];
    check(connection, &calls, &[]);
}

#[test]
fn calls_of_pipelines_and_of_all_connections_are_counted() {
    let server = start_server();
    let mut connections: Vec<_> = (0..10).map(|_| server.connect("")).collect();
    run(&mut connections[0], "CONFIG RESETSTAT", OK);
    let set = request(&[b"SET", b"key", b"v"]);
    let get = request(&[b"GET", b"key"]);
    let push = request(&[b"LPUSH", b"key", b"v"]);
    for connection in &mut connections {
        connection.send(&[set.repeat(30), get.repeat(50), push.repeat(20)].concat());
        connection.expect_reply(&OK.repeat(30));
        connection.expect_reply(&bulk(b"v").repeat(50));
        connection.expect_reply(&WRONG_TYPE.repeat(20));
    }
    let calls = [
        ("set", [300, 0, 0]),
        ("get", [500, 0, 0]),
        ("lpush", [200, 0, 200]),
    ];
    check(&mut connections[7], &calls, &[("WRONGTYPE", 200)]);
}

#[test]
fn a_reply_in_parts_is_no_error() {
    let server = start_server();
    let connection = &mut server.connect("");
    let value = vec![b'-'; 100_000];
    exchange(connection, &request(&[b"SET", b"key", &value]), OK);
    run(connection, "CONFIG RESETSTAT", OK);
    let words: Vec<&[u8]> = [&b"MGET"[..]]
        .into_iter()
        .chain([&b"key"[..]; 50])
        .collect();
    let ping = request(&[b"PING"]);
    connection.send(&[ping.repeat(3), request(&words)].concat());
    connection.expect_reply(&b"+PONG\r\n".repeat(3));
    connection.expect_reply(b"*50\r\n");
    for _ in 0..50 {
        connection.expect_reply(&bulk(&value));
    }
    check(connection, &[("ping", [3, 0, 0]), ("mget", [1, 0, 0])], &[]);
}

#[test]
fn subcommands_have_lines_of_their_own() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "CONFIG RESETSTAT", OK);
    information(connection, "CLIENT LIST");
    information(connection, "client info");
    information(connection, "CLIENT INFO");
    for line in [
        "CLIENT",
        "CLIENT NOSUCH",
        "CONFIG GET",
        "XINFO STREAM",
        "OBJECT NOSUCH key",
        "CLIENT LIST x",
    ] {
        fail(connection, line);
    }
    let calls = [
        ("client", [0, 1, 0]),
        ("client|list", [2, 0, 1]),
        ("client|info", [2, 0, 0]),
        ("config|get", [0, 1, 0]),
        ("xinfo|stream", [0, 1, 0]),
    ];
    check(connection, &calls, &[("ERR", 6)]);
}

#[test]
fn failed_and_rejected_calls_are_told_apart() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "SET key v", OK);
    run(connection, "CONFIG RESETSTAT", OK);
    run(connection, "LPUSH key v", WRONG_TYPE);
    for line in [
        "GET",
        "SET key",
        "SET key v NOSUCH",
        "NOSUCH a",
        "INCR key",
        "EVALSHA abc 0",
        "AUTH a b",
    ] {
        fail(connection, line);
    }
    let calls = [
        ("lpush", [1, 0, 1]),
        ("get", [0, 1, 0]),
        ("set", [1, 1, 1]),
        ("incr", [1, 0, 1]),
        ("evalsha", [1, 0, 1]),
        ("auth", [1, 0, 1]),
    ];
    let errors = [
        ("ERR", 5),
        ("NOSCRIPT", 1),
        ("WRONGPASS", 1),
        ("WRONGTYPE", 1),
    ];
    check(connection, &calls, &errors);
}

#[test]
fn commands_refused_before_they_run_are_rejected() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "CONFIG SET maxmemory-policy noeviction", OK);
    run(connection, "CONFIG SET maxmemory 1", OK);
    run(connection, "CONFIG RESETSTAT", OK);
    fail(connection, "SET key v");
    run(connection, "GET key", MISSING);
    let calls = [("set", [0, 1, 0]), ("get", [1, 0, 0])];
    check(connection, &calls, &[("OOM", 1)]);
}

#[test]
fn commands_before_the_login_are_rejected() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "CONFIG SET requirepass secret", OK);
    run(connection, "CONFIG RESETSTAT", OK);
    let other = &mut server.connect("");
    fail(other, "GET key");
    fail(other, "AUTH wrong");
    run(other, "AUTH secret", OK);
    let calls = [("get", [0, 1, 0]), ("auth", [2, 0, 1])];
    check(connection, &calls, &[("NOAUTH", 1), ("WRONGPASS", 1)]);
}

#[test]
fn commands_of_a_listening_connection_are_rejected() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "CONFIG RESETSTAT", OK);
    let other = &mut server.connect("");
    let confirmed = b"*3\r\n$9\r\nsubscribe\r\n$1\r\na\r\n:1\r\n";
    run(other, "SUBSCRIBE a", confirmed);
    fail(other, "GET key");
    let calls = [("subscribe", [1, 0, 0]), ("get", [0, 1, 0])];
    check(connection, &calls, &[("ERR", 1)]);
}

#[test]
fn commands_of_transactions_are_counted_when_they_run() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "CONFIG RESETSTAT", OK);
    run(connection, "MULTI", OK);
    run(connection, "SET key v", QUEUED);
    run(connection, "LPUSH key v", QUEUED);
    run(connection, "CLIENT ID", QUEUED);
    run(connection, "DEL key", QUEUED);
    let other = &mut server.connect("");
    check(other, &[("multi", [1, 0, 0])], &[]);
    send(connection, "EXEC");
    connection.expect_reply(b"*4\r\n+OK\r\n");
    connection.expect_reply(WRONG_TYPE);
    read_line(connection);
    connection.expect_reply(ONE);
    let calls = [
        ("exec", [1, 0, 0]),
        ("set", [1, 0, 0]),
        ("lpush", [1, 0, 1]),
        ("client|id", [1, 0, 0]),
        ("del", [1, 0, 0]),
    ];
    check(connection, &calls, &[("WRONGTYPE", 1)]);
}

#[test]
fn errors_around_transactions_are_counted() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "CONFIG RESETSTAT", OK);
    run(connection, "MULTI", OK);
    fail(connection, "GET");
    fail(connection, "NOSUCH");
    fail(connection, "MULTI");
    fail(connection, "EXEC");
    fail(connection, "EXEC");
    fail(connection, "DISCARD");
    run(connection, "MULTI", OK);
    run(connection, "GET key", QUEUED);
    run(connection, "DISCARD", OK);
    let calls = [
        ("multi", [2, 1, 0]),
        ("get", [0, 1, 0]),
        ("exec", [2, 0, 2]),
        ("discard", [2, 0, 1]),
    ];
    check(connection, &calls, &[("ERR", 5), ("EXECABORT", 1)]);
}

#[test]
fn commands_of_scripts_are_counted() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "CONFIG RESETSTAT", OK);
    let script =
        "for i = 1, 5 do redis.call('SET', KEYS[1], 'v') end return redis.call('GET', KEYS[1])";
    assert_eq!(evaluate(connection, script), "$1");
    connection.expect_reply(b"v\r\n");
    let calls = [("eval", [1, 0, 0]), ("set", [5, 0, 0]), ("get", [1, 0, 0])];
    check(connection, &calls, &[]);
}

#[test]
fn commands_of_scripts_with_other_keys_are_counted_once() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "CONFIG RESETSTAT", OK);
    let script = "for i = 1, 50 do redis.call('GET', 'other' .. i) end return 1";
    assert_eq!(evaluate(connection, script), ":1");
    check(connection, &[("eval", [1, 0, 0]), ("get", [50, 0, 0])], &[]);
}

#[test]
fn an_error_inside_a_script_is_counted_once() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "SET key v", OK);
    run(connection, "CONFIG RESETSTAT", OK);
    let push = [("eval", [1, 0, 1]), ("lpush", [1, 0, 1])];
    let quiet = [("eval", [1, 0, 0]), ("lpush", [1, 0, 1])];
    let own = [("eval", [1, 0, 1])];
    let get = [("eval", [1, 0, 1]), ("get", [0, 1, 0])];
    let steps: [(&str, Calls, Errors); 8] = [
        (
            "return redis.call('LPUSH', KEYS[1], 'v')",
            &push,
            &[("WRONGTYPE", 1)],
        ),
        (
            "return redis.pcall('LPUSH', KEYS[1], 'v')",
            &push,
            &[("WRONGTYPE", 1)],
        ),
        (
            "redis.pcall('LPUSH', KEYS[1], 'v') return 1",
            &quiet,
            &[("WRONGTYPE", 1)],
        ),
        (
            "redis.pcall('LPUSH', KEYS[1], 'v') return {err = 'OWN text'}",
            &push,
            &[("OWN", 1), ("WRONGTYPE", 1)],
        ),
        ("return redis.pcall('GET')", &get, &[("ERR", 1)]),
        ("return redis.pcall('NOSUCH')", &own, &[("ERR", 1)]),
        ("return redis.call()", &own, &[("ERR", 1)]),
        ("error('text')", &own, &[("ERR", 1)]),
    ];
    for (script, calls, errors) in steps {
        evaluate(connection, script);
        check(connection, calls, errors);
    }
}

#[test]
fn the_first_word_of_an_error_names_it() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "CONFIG RESETSTAT", OK);
    for error in ["OWN text", "a:b=c d", "low word", "single"] {
        evaluate(connection, &format!("return {{err = '{error}'}}"));
    }
    let errors = [("ERR", 1), ("OWN", 1), ("a_b=c", 1), ("low", 1)];
    check(connection, &[("eval", [4, 0, 4])], &errors);
}

#[test]
fn first_words_are_limited() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "CONFIG RESETSTAT", OK);
    for number in 0..200 {
        evaluate(connection, &format!("return {{err = 'E{number} text'}}"));
    }
    evaluate(connection, "return {err = 'E0 text'}");
    let text = information(connection, "INFO errorstats");
    assert_eq!(text.lines().count(), 130);
    assert!(text.contains("errorstat_E0:count=2\r\n"), "{text}");
    let rest = "errorstat_ERRORSTATS_OVERFLOW:count=72\r\n";
    assert!(text.contains(rest), "{text}");
    check_total(connection, 201);
}

#[test]
fn a_waiting_command_can_still_fail() {
    let server = start_server();
    let connection = &mut server.connect("");
    let waiting = &mut server.connect("");
    run(connection, "XGROUP CREATE stream g $ MKSTREAM", OK);
    run(connection, "CONFIG RESETSTAT", OK);
    run(waiting, "BLPOP list 0.01", b"*-1\r\n");
    send(waiting, "XREADGROUP GROUP g c BLOCK 0 STREAMS stream >");
    let deadline = Instant::now() + LIMIT;
    while !information(connection, "INFO clients").contains("\r\nblocked_clients:1\r\n") {
        assert!(Instant::now() < deadline, "XREADGROUP does not wait");
    }
    run(connection, "DEL stream", ONE);
    assert!(read_line(waiting).starts_with("-NOGROUP "));
    let text = information(connection, "INFO commandstats");
    for (start, calls) in [
        ("cmdstat_blpop:", [1, 0, 0]),
        ("cmdstat_xreadgroup:", [1, 0, 1]),
    ] {
        let line = text.lines().find(|line| line.starts_with(start));
        assert_eq!(read_calls(line.expect(&text)).1, calls);
    }
    check_errors(connection, &[("NOGROUP", 1)]);
}

#[test]
fn sections_are_shown_when_they_are_asked_for() {
    let server = start_server();
    let connection = &mut server.connect("");
    for (line, has_calls, has_errors) in [
        ("INFO", false, true),
        ("INFO default", false, true),
        ("INFO all", true, true),
        ("INFO everything", true, true),
        ("INFO CommandStats", true, false),
        ("INFO ERRORSTATS", false, true),
        ("INFO default commandstats", true, true),
        ("INFO server", false, false),
    ] {
        let text = information(connection, line);
        assert_eq!(text.contains("# Commandstats\r\n"), has_calls, "{line}");
        assert_eq!(text.contains("# Errorstats\r\n"), has_errors, "{line}");
    }
}

#[test]
fn reset_forgets_calls_and_errors() {
    let server = start_server();
    let connection = &mut server.connect("");
    for _ in 0..2 {
        run(connection, "SET key v", OK);
        run(connection, "LPUSH key v", WRONG_TYPE);
        fail(connection, "GET");
        run(connection, "CONFIG RESETSTAT", OK);
        check_calls(connection, &[]);
        run(connection, "CONFIG RESETSTAT", OK);
        check_errors(connection, &[]);
    }
}
