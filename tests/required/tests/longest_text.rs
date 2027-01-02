use std::fs;
use std::thread::sleep;
use std::time::Duration;

use support::{Connection, OwnServer, array, free_port, request, run, start_server_with};

const NAME: &str = "proto-max-bulk-len";
const LEAST: usize = 1 << 20;
const TOO_LONG: &[u8] = b"-ERR string exceeds maximum allowed size (proto-max-bulk-len)\r\n";
const BAD_LENGTH: &[u8] = b"-ERR Protocol error: invalid bulk length\r\n";
const BAD_OFFSET: &[u8] = b"-ERR bit offset is not an integer or out of range\r\n";

fn start(size: &str) -> OwnServer {
    start_server_with(&["--proto-max-bulk-len", size], &[])
}

fn change(connection: &mut Connection, value: &str, reply: &[u8]) {
    connection.send(&request(&[
        b"CONFIG",
        b"SET",
        NAME.as_bytes(),
        value.as_bytes(),
    ]));
    connection.expect_reply(reply);
}

fn expect(connection: &mut Connection, value: &str) {
    run(
        connection,
        "CONFIG GET proto-max-bulk-len",
        &array(&[NAME, value]),
    );
}

#[test]
fn values() {
    let server = start("2mb");
    let mut connection = server.connect("values: ");
    expect(&mut connection, "2097152");
    for (value, shown) in [
        ("1mb", "1048576"),
        ("1048577", "1048577"),
        ("3MB", "3145728"),
        ("9223372036854775807", "9223372036854775807"),
        ("512mb", "536870912"),
    ] {
        change(&mut connection, value, b"+OK\r\n");
        expect(&mut connection, shown);
    }
    let range = "argument must be between 1048576 and 9223372036854775807 inclusive";
    let memory = "argument must be a memory value";
    for (value, reason) in [
        ("1048575", range),
        ("", range),
        ("9223372036854775808", range),
        ("-1", memory),
        ("1x", memory),
    ] {
        let start = "-ERR CONFIG SET failed (possibly related to argument 'proto-max-bulk-len')";
        let error = format!("{start} - {reason}\r\n");
        change(&mut connection, value, error.as_bytes());
    }
    expect(&mut connection, "536870912");
    let about = b"*1\r\n*8\r\n$4\r\nname\r\n$18\r\nproto-max-bulk-len\r\n$4\r\ntype\r\n\
        $7\r\nnumeric\r\n$5\r\nflags\r\n*1\r\n$5\r\ndebug\r\n$5\r\nrange\r\n*2\r\n\
        $7\r\n1048576\r\n$19\r\n9223372036854775807\r\n";
    run(&mut connection, "CONFIG INFO proto-max-bulk-len", about);
}

#[test]
fn texts_in_requests() {
    let server = start("1mb");
    let mut connection = server.connect("requests: ");
    let longest = vec![b'x'; LEAST];
    connection.send(&request(&[b"SET", b"key", &longest]));
    connection.expect_reply(b"+OK\r\n");
    run(&mut connection, "STRLEN key", b":1048576\r\n");
    let mut refused = server.connect("refused: ");
    refused.send(b"*3\r\n$3\r\nSET\r\n$3\r\nkey\r\n$1048577\r\n");
    refused.expect_reply(BAD_LENGTH);
    change(&mut connection, "2mb", b"+OK\r\n");
    let longer = vec![b'x'; LEAST + 1];
    connection.send(&request(&[b"SET", b"key", &longer]));
    connection.expect_reply(b"+OK\r\n");
    run(&mut connection, "STRLEN key", b":1048577\r\n");
    change(&mut connection, "1gb", b"+OK\r\n");
    connection.send(b"*2\r\n$4\r\nECHO\r\n$536870913\r\n");
    sleep(Duration::from_millis(50));
    assert!(!connection.is_answered());
}

#[test]
fn texts_that_grow() {
    let server = start("1mb");
    let mut connection = server.connect("grow: ");
    for (line, reply) in [
        ("SETRANGE key 1048575 x", &b":1048576\r\n"[..]),
        ("SETRANGE key 1048576 x", TOO_LONG),
        ("SETRANGE new 1048575 xy", TOO_LONG),
        ("EXISTS new", b":0\r\n"),
        ("APPEND key x", TOO_LONG),
        ("SETBIT key 8388607 1", b":0\r\n"),
        ("SETBIT key 8388608 1", BAD_OFFSET),
        ("GETBIT key 8388608", BAD_OFFSET),
        ("BITFIELD key GET u8 #1048575", b"*1\r\n:121\r\n"),
        ("BITFIELD key GET u8 #1048576", BAD_OFFSET),
        ("CONFIG SET proto-max-bulk-len 2mb", b"+OK\r\n"),
        ("APPEND key x", b":1048577\r\n"),
        ("GETBIT key 8388608", b":0\r\n"),
        ("CONFIG SET proto-max-bulk-len 1mb", b"+OK\r\n"),
        ("APPEND key x", TOO_LONG),
        ("SETRANGE key 3 x", b":1048577\r\n"),
        ("STRLEN key", b":1048577\r\n"),
        (
            "CONFIG SET proto-max-bulk-len 9223372036854775807",
            b"+OK\r\n",
        ),
        ("GETBIT key 9223372036854775807", b":0\r\n"),
        ("BITFIELD key GET u8 #1099511627776", b"*1\r\n:0\r\n"),
    ] {
        run(&mut connection, line, reply);
    }
}

#[test]
fn a_replica_takes_longer_texts() {
    let primary = start("2mb");
    let port = primary.port().to_string();
    let replica = start_server_with(
        &[
            "--proto-max-bulk-len",
            "1mb",
            "--replicaof",
            "127.0.0.1",
            &port,
        ],
        &[],
    );
    let mut connection = primary.connect("primary: ");
    connection.send(&request(&[b"SET", b"first", &vec![b'x'; LEAST + 1]]));
    connection.expect_reply(b"+OK\r\n");
    run(&mut connection, "WAIT 1 0", b":1\r\n");
    connection.send(&request(&[b"SET", b"second", &vec![b'x'; LEAST + 2]]));
    connection.expect_reply(b"+OK\r\n");
    run(&mut connection, "WAIT 1 0", b":1\r\n");
    let mut copy = replica.connect("replica: ");
    run(&mut copy, "STRLEN second", b":1048578\r\n");
    run(&mut copy, "STRLEN first", b":1048577\r\n");
}

#[test]
fn in_the_file() {
    let path = std::env::temp_dir().join(format!("longest-text-{}.conf", free_port().unwrap()));
    fs::write(&path, "proto-max-bulk-len 2mb\n").unwrap();
    let server = start_server_with(&[path.to_str().unwrap()], &[]);
    let mut connection = server.connect("file: ");
    expect(&mut connection, "2097152");
    for (value, line) in [("3mb", "3mb"), ("1048577", "1048577"), ("1gb", "1gb")] {
        change(&mut connection, value, b"+OK\r\n");
        run(&mut connection, "CONFIG REWRITE", b"+OK\r\n");
        let text = fs::read_to_string(&path).unwrap();
        let wanted = format!("proto-max-bulk-len {line}");
        assert!(text.lines().any(|line| line == wanted), "{text}");
    }
    fs::remove_file(&path).unwrap();
}
