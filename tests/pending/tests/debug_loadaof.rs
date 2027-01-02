use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, OwnServer, expect_seconds_left, request, run, start_server_with};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const MISSING: &[u8] = b"$-1\r\n";

fn ask(connection: &mut Connection, line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&[request(&words), request(&[b"ECHO", b"done"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(b"$4\r\ndone\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    reply
}

// Valkey loads what its append only file holds. A server without this setting refuses it.
fn start() -> (OwnServer, Connection) {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let mut connection = server.connect("");
    ask(&mut connection, "CONFIG SET appendonly yes");
    let idle = b"aof_rewrite_in_progress:0";
    let is_idle = |text: Vec<u8>| text.windows(idle.len()).any(|part| part == idle);
    while !is_idle(ask(&mut connection, "INFO persistence")) {
        sleep(Duration::from_millis(10));
    }
    (server, connection)
}

fn run_all(connection: &mut Connection, steps: &[(&str, &[u8])]) {
    for (line, reply) in steps {
        println!("{line}");
        run(connection, line, reply);
    }
}

#[test]
fn all_kinds_of_values_are_as_before() {
    let (_server, mut connection) = start();
    for line in [
        "SET text value",
        "RPUSH list a b c",
        "SADD set a 1 2",
        "HSET hash a 1 b 2",
        "HEXPIRE hash 1000 FIELDS 1 a",
        "ZADD sorted 1 a 2.5 b",
        "PHSET paths p FIELDS 2 a 1 b 2",
        "XADD stream 1-1 a b",
        "SELECT 3",
        "RPUSH other x",
    ] {
        assert!(!ask(&mut connection, line).starts_with(b"-"), "{line}");
    }
    let before = ask(&mut connection, "DEBUG DIGEST");
    run(&mut connection, "DEBUG LOADAOF", OK);
    assert_eq!(ask(&mut connection, "DEBUG DIGEST"), before);
    run_all(
        &mut connection,
        &[
            ("LRANGE other 0 -1", b"*1\r\n$1\r\nx\r\n"),
            ("SELECT 0", OK),
            ("DBSIZE", b":7\r\n"),
            ("HPERSIST hash FIELDS 2 a b", b"*2\r\n:1\r\n:-1\r\n"),
        ],
    );
}

#[test]
fn times_are_kept() {
    let (_server, mut connection) = start();
    run_all(
        &mut connection,
        &[
            ("SET timed 1 EX 1500", OK),
            ("SET timed 2 KEEPTTL", OK),
            ("SET lasting 1 EX 1500", OK),
            ("GETEX lasting PERSIST", b"$1\r\n1\r\n"),
            ("SET exact 1 PXAT 4000000000123", OK),
            ("debug loadaof", OK),
            ("GET timed", b"$1\r\n2\r\n"),
            ("TTL lasting", b":-1\r\n"),
            ("PEXPIRETIME exact", b":4000000000123\r\n"),
        ],
    );
    expect_seconds_left(&mut connection, "timed", 1500);
}

#[test]
fn groups_of_streams_are_kept() {
    let (_server, mut connection) = start();
    run_all(
        &mut connection,
        &[
            ("XADD stream 0-3 a b", b"$3\r\n0-3\r\n"),
            ("XADD stream 0-4 a b", b"$3\r\n0-4\r\n"),
            ("XGROUP CREATE stream group 0", OK),
            ("XGROUP CREATECONSUMER stream group idle", b":1\r\n"),
        ],
    );
    ask(
        &mut connection,
        "XREADGROUP GROUP group reader STREAMS stream >",
    );
    run(&mut connection, "XDEL stream 0-4", b":1\r\n");
    let before = ask(&mut connection, "XINFO GROUPS stream");
    run(&mut connection, "DEBUG LOADAOF", OK);
    assert_eq!(ask(&mut connection, "XINFO GROUPS stream"), before);
    run_all(
        &mut connection,
        &[
            (
                "XPENDING stream group",
                b"*4\r\n:2\r\n$3\r\n0-3\r\n$3\r\n0-4\r\n*1\r\n*2\r\n$6\r\nreader\r\n$1\r\n2\r\n",
            ),
            ("XLEN stream", b":1\r\n"),
            ("XGROUP DELCONSUMER stream group idle", b":0\r\n"),
            ("XGROUP CREATECONSUMER stream group idle", b":1\r\n"),
        ],
    );
}

#[test]
fn an_ended_key_does_not_come_back() {
    let (_server, mut connection) = start();
    run_all(&mut connection, &[("SET a 1 PX 20", OK), ("SET b 1", OK)]);
    sleep(Duration::from_millis(40));
    run_all(
        &mut connection,
        &[
            ("DEBUG LOADAOF", OK),
            ("MGET a b", b"*2\r\n$-1\r\n$1\r\n1\r\n"),
            ("DBSIZE", b":1\r\n"),
        ],
    );
}

#[test]
fn removed_keys_stay_away() {
    let (_server, mut connection) = start();
    run_all(
        &mut connection,
        &[
            ("SET a 1", OK),
            ("SET b 1", OK),
            ("DEBUG LOADAOF", OK),
            ("DEL a", b":1\r\n"),
            ("DEBUG LOADAOF", OK),
            ("GET a", MISSING),
            ("DBSIZE", b":1\r\n"),
        ],
    );
}

#[test]
fn a_transaction_goes_on_after_it() {
    let (_server, mut connection) = start();
    run_all(
        &mut connection,
        &[
            ("SET a 1", OK),
            ("MULTI", OK),
            ("DEBUG LOADAOF", QUEUED),
            ("INCR a", QUEUED),
            ("EXEC", b"*2\r\n+OK\r\n:2\r\n"),
            ("DEBUG LOADAOF", OK),
            ("GET a", b"$1\r\n2\r\n"),
        ],
    );
}

#[test]
fn more_words_change_nothing() {
    let (_server, mut connection) = start();
    run_all(
        &mut connection,
        &[
            ("SET a 1", OK),
            ("DEBUG LOADAOF other", OK),
            ("DEBUG LOADAOF NOSAVE NOFLUSH", OK),
            ("GET a", b"$1\r\n1\r\n"),
        ],
    );
}
