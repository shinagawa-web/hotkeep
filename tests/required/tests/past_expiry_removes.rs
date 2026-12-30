use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);
const ONE: &[u8] = b":1\r\n";
const ZERO: &[u8] = b":0\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const LENGTH: u64 = 20_000_000;

struct Counts {
    changes: u64,
    expired: u64,
}

fn start() -> (OwnServer, Connection) {
    let server = start_server();
    let connection = server.connect("");
    (server, connection)
}

fn pack(line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    request(&words)
}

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

fn number(text: &str, name: &str) -> u64 {
    let mut lines = text.lines().filter_map(|line| line.split_once(':'));
    let found = lines.find(|(field, _)| *field == name);
    found.expect(name).1.parse().unwrap()
}

fn read_counts(connection: &mut Connection) -> Counts {
    Counts {
        changes: number(&read_text(connection), "rdb_changes_since_last_save"),
        expired: number(&read_text(connection), "expired_keys"),
    }
}

fn count(connection: &mut Connection) -> Counts {
    connection.send(&["INFO persistence", "INFO stats"].map(pack).concat());
    read_counts(connection)
}

fn expect_removed(connection: &mut Connection, steps: &[(&str, &[u8])]) {
    let before = count(connection);
    let lines = steps.iter().map(|(line, _)| *line);
    let checks = ["INFO keyspace", "DBSIZE", "INFO persistence", "INFO stats"];
    let requests: Vec<_> = lines.chain(checks).map(pack).collect();
    println!("{steps:?}");
    connection.send(&requests.concat());
    for (_, reply) in steps {
        connection.expect_reply(reply);
    }
    let keyspace = read_text(connection);
    assert!(!keyspace.contains("keys="), "{keyspace}");
    connection.expect_reply(ZERO);
    let after = read_counts(connection);
    assert_eq!(after.changes - before.changes, 1, "changes");
    assert_eq!(after.expired - before.expired, 1, "expired keys");
}

fn expect_all_removed(start: &str, reply: &[u8], changes: &[(&str, &[u8])]) {
    let (_server, mut connection) = self::start();
    for change in changes {
        run(&mut connection, start, reply);
        expect_removed(&mut connection, &[*change]);
    }
}

#[test]
fn expire_removes_a_key() {
    let lines = [
        "EXPIRE key -1",
        "EXPIRE key 0",
        "PEXPIRE key -1",
        "PEXPIRE key 0",
        "EXPIREAT key 1",
        "EXPIREAT key -1",
        "PEXPIREAT key 1",
        "EXPIRE key -1 NX",
        "EXPIRE key -1 LT",
    ];
    expect_all_removed("SET key value", OK, &lines.map(|line| (line, ONE)));
}

#[test]
fn expire_removes_a_key_that_has_an_expiry() {
    let lines = [
        "EXPIRE key -1",
        "PEXPIREAT key 1",
        "EXPIRE key -1 XX",
        "EXPIRE key -1 LT",
    ];
    let changes = lines.map(|line| (line, ONE));
    expect_all_removed("SET key value EX 1000", OK, &changes);
}

#[test]
fn getex_removes_a_key_and_returns_its_value() {
    let value = &bulk(b"value")[..];
    let lines = ["GETEX key PXAT 1", "GETEX key EXAT 1"];
    let changes = lines.map(|line| (line, value));
    expect_all_removed("SET key value", OK, &changes);
    expect_all_removed("SET key value EX 1000", OK, &changes);
}

#[test]
fn expire_removes_a_key_of_every_type() {
    let (_server, mut connection) = start();
    let starts = [
        ("RPUSH key 1", ONE),
        ("SADD key 1", ONE),
        ("ZADD key 1 1", ONE),
        ("HSET key a 1", ONE),
        ("HSETEX key EX 1000 FIELDS 1 a 1", ONE),
        ("XADD key 1-1 a 1", b"$3\r\n1-1\r\n"),
    ];
    for (line, reply) in starts {
        run(&mut connection, line, reply);
        expect_removed(&mut connection, &[("EXPIRE key -1", ONE)]);
    }
}

#[test]
fn the_memory_of_a_removed_key_is_free() {
    let (_server, mut connection) = start();
    let line = format!("SETRANGE key {} x", LENGTH - 1);
    run(&mut connection, &line, format!(":{LENGTH}\r\n").as_bytes());
    connection.send(&pack("INFO memory"));
    let before = number(&read_text(&mut connection), "used_memory");
    connection.send(&["EXPIRE key -1", "INFO memory"].map(pack).concat());
    connection.expect_reply(ONE);
    let after = number(&read_text(&mut connection), "used_memory");
    assert!(after + LENGTH / 2 < before, "{after} of {before} are used");
}

#[test]
fn a_transaction_does_not_see_a_removed_key() {
    let (_server, mut connection) = start();
    run(&mut connection, "SET key value", OK);
    let steps: [(&str, &[u8]); 5] = [
        ("MULTI", OK),
        ("EXPIRE key -1", QUEUED),
        ("DBSIZE", QUEUED),
        ("GETEX key PXAT 1", QUEUED),
        ("EXEC", b"*3\r\n:1\r\n:0\r\n$-1\r\n"),
    ];
    expect_removed(&mut connection, &steps);
}

#[test]
fn a_script_removes_a_key() {
    let changes: [(&str, &[u8]); 2] = [
        ("EVAL return(redis.call('EXPIRE',KEYS[1],'-1')) 1 key", ONE),
        (
            "EVAL return(redis.call('GETEX',KEYS[1],'PXAT','1')) 1 key",
            b"$5\r\nvalue\r\n",
        ),
    ];
    expect_all_removed("SET key value", OK, &changes);
}

#[test]
fn a_removed_key_is_not_copied_or_moved() {
    let (_server, mut connection) = start();
    let steps: [(&str, &[u8]); 5] = [
        ("COPY key other", ZERO),
        ("RENAME key other", b"-ERR no such key\r\n"),
        ("MOVE key 1", ZERO),
        ("PERSIST key", ZERO),
        ("DEL key", ZERO),
    ];
    for step in steps {
        run(&mut connection, "SET key value", OK);
        expect_removed(&mut connection, &[("EXPIRE key -1", ONE), step]);
    }
}

#[test]
fn a_watched_key_that_is_removed_stops_a_transaction() {
    let (server, mut connection) = start();
    let mut other = server.connect("other: ");
    for change in ["EXPIRE key -1", "PEXPIREAT key 1"] {
        run(&mut connection, "SET key value", OK);
        run(&mut other, "WATCH key", OK);
        expect_removed(&mut connection, &[(change, ONE)]);
        run(&mut other, "MULTI", OK);
        run(&mut other, "EXEC", b"*-1\r\n");
    }
}

#[test]
fn a_replica_removes_the_key_too() {
    let (primary, mut writer) = start();
    let (_replica, mut reader) = start();
    run(&mut writer, "SET key value", OK);
    let line = format!("REPLICAOF 127.0.0.1 {}", primary.port());
    run(&mut reader, &line, OK);
    wait_for_keys(&mut reader, "db0:keys=1,");
    expect_removed(&mut writer, &[("EXPIRE key -1", ONE)]);
    run(&mut writer, "SELECT 1", OK);
    run(&mut writer, "SET other value", OK);
    let keyspace = wait_for_keys(&mut reader, "db1:keys=1,");
    assert!(!keyspace.contains("db0:"), "{keyspace}");
}

fn wait_for_keys(connection: &mut Connection, wanted: &str) -> String {
    let deadline = Instant::now() + PATIENCE;
    loop {
        connection.send(&pack("INFO keyspace"));
        let keyspace = read_text(connection);
        if keyspace.contains(wanted) {
            return keyspace;
        }
        assert!(Instant::now() < deadline, "{wanted}: {keyspace}");
        sleep(PAUSE);
    }
}
