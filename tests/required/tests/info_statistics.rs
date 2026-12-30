use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, bulk, exchange, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ONE: &[u8] = b":1\r\n";
const KEYS: u64 = 500;

type Step<'a> = (&'a str, &'a [u8]);

fn read_text(connection: &mut Connection) -> String {
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn information(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    read_text(connection)
}

fn find<'a>(text: &'a str, name: &str) -> &'a str {
    let mut lines = text.lines().filter_map(|line| line.split_once(':'));
    let found = lines.find(|(field, _)| *field == name);
    let Some((_, value)) = found else {
        panic!("INFO has no {name}: {text:?}");
    };
    value
}

fn number(text: &str, name: &str) -> u64 {
    let value = find(text, name);
    let number = value.parse();
    number.unwrap_or_else(|_| panic!("{name} is {value:?}"))
}

fn count(connection: &mut Connection, name: &str) -> u64 {
    number(&information(connection, "INFO stats"), name)
}

fn wait_for(connection: &mut Connection, name: &str, wanted: u64) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let found = count(connection, name);
        if found == wanted {
            return;
        }
        assert!(
            found < wanted && Instant::now() < deadline,
            "{name} is {found}, not {wanted}"
        );
        sleep(PAUSE);
    }
}

fn database_size(connection: &mut Connection) -> u64 {
    connection.send(&request(&[b"DBSIZE"]));
    let mut line = String::new();
    while !line.ends_with("\r\n") {
        line.push(connection.receive_exactly(1)[0].into());
    }
    line[1..].trim_end().parse().unwrap()
}

fn store_much(connection: &mut Connection) -> u64 {
    let value = [b'x'; 20_000];
    for number in 0..KEYS {
        let key = format!("much-{number}");
        exchange(connection, &request(&[b"SET", key.as_bytes(), &value]), OK);
    }
    number(&information(connection, "INFO memory"), "used_memory")
}

fn evict(connection: &mut Connection) -> u64 {
    let used = store_much(connection);
    run(connection, "CONFIG SET maxmemory-policy allkeys-lru", OK);
    let limit = used - 5_000_000;
    run(connection, &format!("CONFIG SET maxmemory {limit}"), OK);
    let deadline = Instant::now() + LIMIT;
    let mut stored = KEYS;
    loop {
        run(connection, &format!("SET small-{stored} v"), OK);
        stored += 1;
        let evicted = count(connection, "evicted_keys");
        let left = database_size(connection);
        if evicted > 0 && evicted + left == stored {
            return evicted;
        }
        assert!(
            Instant::now() < deadline,
            "{evicted} of {stored} keys are evicted and {left} are left"
        );
        sleep(PAUSE);
    }
}

#[test]
fn a_key_that_ran_out_is_counted_when_it_is_read() {
    let server = start_server();
    let connection = &mut server.connect("");
    assert_eq!(count(connection, "expired_keys"), 0);
    for expired in 1..=5 {
        run(connection, "SET key v PX 60", OK);
        sleep(Duration::from_millis(90));
        run(connection, "GET key", MISSING);
        run(connection, "GET key", MISSING);
        wait_for(connection, "expired_keys", expired);
    }
}

#[test]
fn a_key_that_ran_out_is_counted_when_it_is_written() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "SET key v PX 100", OK);
    sleep(Duration::from_millis(130));
    run(connection, "INCR key", ONE);
    assert_eq!(count(connection, "expired_keys"), 1);
}

#[test]
fn keys_that_ran_out_are_counted_without_a_read() {
    let server = start_server();
    let connection = &mut server.connect("");
    assert_eq!(count(connection, "expired_keys"), 0);
    run(connection, "SET stays v", OK);
    run(connection, "SET stays-long v EX 1000", OK);
    for number in 0..50 {
        run(connection, &format!("SET key-{number} v PX 100"), OK);
    }
    run(connection, "HSET hash f v", ONE);
    run(connection, "PEXPIRE hash 1", ONE);
    wait_for(connection, "expired_keys", 51);
}

#[test]
fn a_time_in_the_past_is_counted() {
    let server = start_server();
    let connection = &mut server.connect("");
    let mut expired = 0;
    for line in [
        "EXPIRE key -1",
        "PEXPIRE key 0",
        "EXPIREAT key 1",
        "PEXPIREAT key 1",
    ] {
        run(connection, "SET key v", OK);
        run(connection, line, ONE);
        expired += 1;
        wait_for(connection, "expired_keys", expired);
        run(connection, "GET key", MISSING);
        assert_eq!(count(connection, "expired_keys"), expired, "{line}");
    }
    run(connection, "SET key v", OK);
    run(connection, "GETEX key EXAT 1", &bulk(b"v"));
    wait_for(connection, "expired_keys", expired + 1);
    run(connection, "SET key v EXAT 1", OK);
    run(connection, "GET key", MISSING);
    assert_eq!(count(connection, "expired_keys"), expired + 1);
}

#[test]
fn deleted_keys_are_not_expired_and_not_evicted() {
    let server = start_server();
    let connection = &mut server.connect("");
    for line in ["DEL key", "UNLINK key", "PERSIST key"] {
        run(connection, "SET key v EX 1000", OK);
        run(connection, line, ONE);
    }
    run(connection, "SET key other", OK);
    run(connection, "FLUSHALL", OK);
    assert_eq!(count(connection, "expired_keys"), 0);
    assert_eq!(count(connection, "evicted_keys"), 0);
}

#[test]
fn evicted_keys_are_counted() {
    let server = start_server();
    let connection = &mut server.connect("");
    assert_eq!(count(connection, "evicted_keys"), 0);
    evict(connection);
    assert_eq!(count(connection, "expired_keys"), 0);
}

#[test]
fn a_refused_write_evicts_nothing() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "SET key v", OK);
    run(connection, "CONFIG SET maxmemory-policy noeviction", OK);
    run(connection, "CONFIG SET maxmemory 1", OK);
    let refused = b"-OOM command not allowed when used memory > 'maxmemory'.\r\n";
    run(connection, "SET other v", refused);
    assert_eq!(count(connection, "evicted_keys"), 0);
    run(connection, "GET key", &bulk(b"v"));
}

#[test]
fn processed_commands_are_counted() {
    let server = start_server();
    let connection = &mut server.connect("");
    let wrong = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
    let arguments = b"-ERR wrong number of arguments for 'get' command\r\n";
    let aborted = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
    let steps: [(&[Step], u64); 7] = [
        (&[], 0),
        (&[("PING", b"+PONG\r\n"), ("SET key v", OK)], 2),
        (&[("LPUSH key v", wrong)], 1),
        (&[("GET", arguments)], 0),
        (&[("MULTI", OK), ("GET", arguments), ("EXEC", aborted)], 2),
        (&[("MULTI", OK), ("DEL key", QUEUED), ("DISCARD", OK)], 2),
        (
            &[
                ("MULTI", OK),
                ("DEL key", QUEUED),
                ("EXEC", b"*1\r\n:1\r\n"),
            ],
            3,
        ),
    ];
    for (lines, processed) in steps {
        let before = count(connection, "total_commands_processed");
        for (line, reply) in lines {
            run(connection, line, reply);
        }
        let after = count(connection, "total_commands_processed");
        let lines: Vec<_> = lines.iter().map(|(line, _)| line).collect();
        assert_eq!(after - before, processed + 1, "{lines:?}");
    }
}

#[test]
fn processed_commands_of_scripts_are_counted() {
    let server = start_server();
    let connection = &mut server.connect("");
    let before = count(connection, "total_commands_processed");
    let script = b"redis.call('SET', KEYS[1], 'v') return redis.call('EXISTS', KEYS[1])";
    exchange(connection, &request(&[b"EVAL", script, b"1", b"key"]), ONE);
    let after = count(connection, "total_commands_processed");
    assert_eq!(after - before, 4);
}

#[test]
fn processed_commands_of_a_pipeline_and_of_all_connections_are_counted() {
    let server = start_server();
    let mut connections: Vec<_> = (0..10).map(|_| server.connect("")).collect();
    let before = count(&mut connections[0], "total_commands_processed");
    for connection in &mut connections {
        connection.send(&request(&[b"PING"]).repeat(50));
        connection.expect_reply(&b"+PONG\r\n".repeat(50));
    }
    let after = count(&mut connections[0], "total_commands_processed");
    assert_eq!(after - before, 501);
}

#[test]
fn received_connections_are_counted() {
    let server = start_server();
    let connection = &mut server.connect("");
    let before = count(connection, "total_connections_received");
    assert!(before > 0);
    for _ in 0..5 {
        run(&mut server.connect(""), "PING", b"+PONG\r\n");
    }
    let after = count(connection, "total_connections_received");
    assert_eq!(after - before, 5);
}

#[test]
fn operations_per_second_is_a_number() {
    let server = start_server();
    let connection = &mut server.connect("");
    count(connection, "instantaneous_ops_per_sec");
    connection.send(&request(&[b"PING"]).repeat(100));
    connection.expect_reply(&b"+PONG\r\n".repeat(100));
    count(connection, "instantaneous_ops_per_sec");
}

#[test]
fn reset_sets_the_counts_to_zero() {
    let server = start_server();
    let connection = &mut server.connect("");
    let names = [
        "keyspace_hits",
        "keyspace_misses",
        "expired_keys",
        "evicted_keys",
        "total_connections_received",
    ];
    for reset in ["CONFIG RESETSTAT", "config resetstat"] {
        evict(connection);
        run(connection, "CONFIG SET maxmemory 0", OK);
        run(connection, "SET key v", OK);
        run(connection, "GET key", &bulk(b"v"));
        run(connection, "GET no", MISSING);
        run(connection, "EXPIRE key -1", ONE);
        wait_for(connection, "expired_keys", 1);
        run(&mut server.connect(""), "PING", b"+PONG\r\n");
        for name in names {
            assert!(count(connection, name) > 0, "{name} is 0 before {reset}");
        }
        run(connection, reset, OK);
        let text = information(connection, "INFO stats");
        for name in names {
            assert_eq!(number(&text, name), 0, "{name} after {reset}");
        }
        assert!(number(&text, "total_commands_processed") <= 1);
        run(connection, "GET no", MISSING);
        assert_eq!(count(connection, "keyspace_misses"), 1);
        run(connection, "FLUSHALL", OK);
    }
}

#[test]
fn reset_sets_the_counts_of_all_connections_to_zero() {
    let server = start_server();
    let mut connections: Vec<_> = (0..20).map(|_| server.connect("")).collect();
    for connection in &mut connections {
        run(connection, "GET no", MISSING);
    }
    assert_eq!(count(&mut connections[0], "keyspace_misses"), 20);
    run(&mut connections[7], "CONFIG RESETSTAT", OK);
    for connection in &mut connections {
        assert_eq!(count(connection, "keyspace_misses"), 0);
    }
}

#[test]
fn reset_leaves_the_other_fields() {
    let server = start_server();
    let connection = &mut server.connect("");
    let _other = {
        let mut other = server.connect("");
        run(&mut other, "PING", b"+PONG\r\n");
        other
    };
    run(connection, "CONFIG SET maxmemory 100mb", OK);
    let full = store_much(connection);
    run(connection, "FLUSHALL", OK);
    run(connection, "SET key v EX 1000", OK);
    let deadline = Instant::now() + LIMIT;
    while number(&information(connection, "INFO server"), "uptime_in_seconds") == 0 {
        assert!(Instant::now() < deadline, "uptime_in_seconds stays 0");
        sleep(PAUSE);
    }
    run(connection, "CONFIG RESETSTAT", OK);
    let text = information(connection, "INFO");
    assert!(number(&text, "uptime_in_seconds") > 0);
    assert!(number(&text, "used_memory") > 0);
    assert!(number(&text, "used_memory_peak") + 1_000_000 > full);
    assert_eq!(number(&text, "connected_clients"), 2);
    assert_eq!(number(&text, "maxmemory"), 100 * 1024 * 1024);
    assert!(find(&text, "db0").starts_with("keys=1,expires=1,"));
    run(connection, "GET key", &bulk(b"v"));
}

#[test]
fn reset_with_arguments_and_inside_transactions_and_scripts() {
    let server = start_server();
    let connection = &mut server.connect("");
    let error = b"-ERR wrong number of arguments for 'config|resetstat' command\r\n";
    run(connection, "GET no", MISSING);
    run(connection, "CONFIG RESETSTAT text", error);
    run(connection, "config resetstat a b", error);
    let script = b"return redis.pcall('CONFIG', 'RESETSTAT')";
    connection.send(&request(&[b"EVAL", script, b"0"]));
    let start = b"-ERR This Valkey command is not allowed from script";
    connection.expect_reply(start);
    while connection.receive_exactly(1) != b"\n" {}
    assert_eq!(count(connection, "keyspace_misses"), 1);
    run(connection, "MULTI", OK);
    run(connection, "CONFIG RESETSTAT", QUEUED);
    run(connection, "EXEC", b"*1\r\n+OK\r\n");
    assert_eq!(count(connection, "keyspace_misses"), 0);
}
