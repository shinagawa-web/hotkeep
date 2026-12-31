use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, OwnServer, request, run, start_server_with};

const NONE: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const MISSING: &[u8] = b"$-1\r\n";

fn start_with_ended(line: &str) -> (OwnServer, Connection) {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let mut connection = server.connect("");
    run(&mut connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    run(&mut connection, line, ONE);
    run(&mut connection, "PEXPIRE ended 20", ONE);
    sleep(Duration::from_millis(40));
    (server, connection)
}

#[test]
fn memory_usage_finds_an_ended_key_and_leaves_it() {
    let (_server, mut connection) = start_with_ended("RPUSH ended value");
    connection.send(&request(&[b"MEMORY", b"USAGE", b"ended"]));
    assert_eq!(connection.receive_exactly(1), b":");
    while connection.receive_exactly(1) != b"\n" {}
    run(&mut connection, "DBSIZE", ONE);
    run(&mut connection, "EXISTS ended", NONE);
    run(&mut connection, "MEMORY USAGE ended", MISSING);
}

#[test]
fn smove_from_a_missing_set_removes_an_ended_target() {
    let (_server, mut connection) = start_with_ended("SADD ended member");
    run(&mut connection, "SMOVE missing ended member", NONE);
    run(&mut connection, "DBSIZE", NONE);
}
