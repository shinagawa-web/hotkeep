use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, OwnServer, free_port, request, run, start_cluster_with_replicas,
    start_server,
};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const PONG: &[u8] = b"+PONG\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const NOTHING: &[u8] = b"*0\r\n";
const READ_ONLY: &[u8] = b"-READONLY You can't write against a read only replica.\r\n";
const EXEC_READ_ONLY: &[u8] = b"-EXECABORT Transaction discarded because of: \
    READONLY You can't write against a read only replica.\r\n";
const FAILED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const CHANGED: &[u8] = b"-UNBLOCKED force unblock from blocking operation, \
    instance state changed (master -> replica?)\r\n";

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Able,
    AbleReader,
    Unable,
}

use Kind::{Able, AbleReader, Unable};

fn open(server: &OwnServer, kind: Kind) -> Connection {
    let mut connection = server.connect("client: ");
    if kind != Unable {
        run(&mut connection, "CLIENT CAPA redirect", OK);
    }
    if kind == AbleReader {
        run(&mut connection, "READONLY", OK);
    }
    connection
}

fn open_all(server: &OwnServer) -> [Connection; 3] {
    [Able, AbleReader, Unable].map(|kind| open(server, kind))
}

fn redirect_to(port: u16) -> Vec<u8> {
    format!("-REDIRECT 127.0.0.1:{port}\r\n").into_bytes()
}

fn follow(server: &OwnServer, port: u16) {
    let mut connection = server.connect("operator: ");
    let line = format!("REPLICAOF 127.0.0.1 {port}");
    run(&mut connection, &line, OK);
}

fn start_replica() -> (OwnServer, Vec<u8>) {
    let server = start_server();
    let port = free_port().unwrap();
    follow(&server, port);
    (server, redirect_to(port))
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut start = Vec::new();
    while !start.ends_with(b"\r\n") {
        start.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&start[1..]).unwrap().trim_end();
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8_lossy(&text).into()
}

#[track_caller]
fn wait_for(connection: &mut Connection, line: &str, part: &str) {
    let deadline = Instant::now() + PATIENCE;
    while !ask(connection, line).contains(part) {
        assert!(Instant::now() < deadline, "{line} does not show {part}");
        sleep(PAUSE);
    }
}

fn queue(connection: &mut Connection, lines: &[&str]) {
    run(connection, "MULTI", OK);
    for line in lines {
        run(connection, line, QUEUED);
    }
}

#[test]
fn reads_go_to_the_primary_without_readonly() {
    let (server, redirect) = start_replica();
    let [mut able, mut reader, mut unable] = open_all(&server);
    for (line, reply) in [
        ("GET key", MISSING),
        ("MGET key", b"*1\r\n$-1\r\n"),
        ("EXISTS key", ZERO),
        ("PFCOUNT key", ZERO),
        ("TYPE key", b"+none\r\n"),
        ("DBSIZE", ZERO),
        ("RANDOMKEY", MISSING),
        ("KEYS *", NOTHING),
        ("SCAN 0", b"*2\r\n$1\r\n0\r\n*0\r\n"),
        ("OBJECT ENCODING key", MISSING),
        ("MEMORY USAGE key", MISSING),
        ("XREAD STREAMS key 0", b"*-1\r\n"),
        ("EVAL_RO return{} 0", NOTHING),
        ("EVAL_RO return{} 1 key", NOTHING),
    ] {
        run(&mut able, line, &redirect);
        run(&mut reader, line, reply);
        run(&mut unable, line, reply);
    }
    run(&mut able, "FCALL_RO none 0", &redirect);
    run(
        &mut reader,
        "FCALL_RO none 0",
        b"-ERR Function not found\r\n",
    );
}

#[test]
fn writes_go_to_the_primary_also_with_readonly() {
    let (server, redirect) = start_replica();
    let [mut able, mut reader, mut unable] = open_all(&server);
    for line in [
        "SET key value",
        "INCR key",
        "FLUSHALL",
        "FLUSHDB",
        "SWAPDB 0 1",
        "BLPOP key 1",
        "GETEX key",
        "FUNCTION FLUSH",
        "XGROUP CREATE key group 0",
    ] {
        run(&mut able, line, &redirect);
        run(&mut reader, line, &redirect);
        run(&mut unable, line, READ_ONLY);
    }
    let script: &[&[u8]] = &[b"EVAL", b"#!lua\nreturn 1", b"0"];
    for (connection, reply) in [
        (&mut able, &*redirect),
        (&mut reader, &redirect),
        (&mut unable, READ_ONLY),
    ] {
        connection.send(&request(script));
        connection.expect_reply(reply);
    }
}

#[test]
fn other_commands_are_answered() {
    let (server, redirect) = start_replica();
    run(&mut open(&server, Able), "GET key", &redirect);
    let wrong = b"-ERR wrong number of arguments for 'get' command\r\n";
    for mut connection in open_all(&server) {
        for (line, reply) in [
            ("PING", PONG),
            ("ECHO text", b"$4\r\ntext\r\n"),
            ("PUBLISH channel text", ZERO),
            ("SPUBLISH channel text", ZERO),
            ("SELECT 0", OK),
            ("WATCH key", OK),
            ("UNWATCH", OK),
            ("SCRIPT FLUSH", OK),
            ("EVAL return{} 0", NOTHING),
            ("EVAL return{} 1 key", NOTHING),
            ("GET", wrong),
            ("EXEC", b"-ERR EXEC without MULTI\r\n"),
        ] {
            run(&mut connection, line, reply);
        }
        assert!(ask(&mut connection, "INFO replication").contains("role:slave"));
    }
}

#[test]
fn a_primary_answers_all() {
    let (server, redirect) = start_replica();
    let [mut able, mut reader, _] = open_all(&server);
    run(&mut able, "GET key", &redirect);
    run(&mut able, "REPLICAOF NO ONE", OK);
    for connection in [&mut able, &mut reader] {
        run(connection, "SET key value", OK);
        run(connection, "GET key", b"$5\r\nvalue\r\n");
        run(connection, "DBSIZE", ONE);
    }
}

#[test]
fn readwrite_and_reset_end_readonly() {
    let (server, redirect) = start_replica();
    for (line, reply) in [("READWRITE", OK), ("RESET", b"+RESET\r\n")] {
        let mut reader = open(&server, AbleReader);
        run(&mut reader, "GET key", MISSING);
        run(&mut reader, line, reply);
        run(&mut reader, "GET key", &redirect);
    }
}

#[test]
fn a_subscriber_is_redirected() {
    let (server, redirect) = start_replica();
    let mut able = open(&server, Able);
    let subscribed = b"*3\r\n$9\r\nsubscribe\r\n$1\r\nc\r\n:1\r\n";
    run(&mut able, "SUBSCRIBE c", subscribed);
    run(&mut able, "GET key", &redirect);
    run(&mut able, "SET key value", &redirect);
}

#[test]
fn in_a_transaction() {
    let (server, redirect) = start_replica();
    let [mut able, mut reader, mut unable] = open_all(&server);
    for line in ["GET key", "DBSIZE", "SET key value", "FLUSHALL"] {
        queue(&mut able, &["PING"]);
        run(&mut able, line, &redirect);
        run(&mut able, "EXEC", FAILED);
    }
    queue(&mut able, &["PING", "EVAL return{} 0"]);
    run(&mut able, "EXEC", b"*2\r\n+PONG\r\n*0\r\n");
    queue(&mut reader, &["GET key"]);
    run(&mut reader, "SET key value", &redirect);
    run(&mut reader, "EXEC", FAILED);
    queue(&mut reader, &["GET key", "DBSIZE"]);
    run(&mut reader, "EXEC", b"*2\r\n$-1\r\n:0\r\n");
    queue(&mut unable, &["GET key"]);
    run(&mut unable, "SET key value", READ_ONLY);
    run(&mut unable, "EXEC", FAILED);
}

#[test]
fn a_transaction_from_before() {
    let server = start_server();
    let lines: [&[&str]; 6] = [
        &["PING", "GET key"],
        &["DBSIZE"],
        &["GET key", "SET key value"],
        &["FLUSHALL"],
        &["FUNCTION FLUSH"],
        &["PING"],
    ];
    let mut opened = lines.map(|lines| {
        let mut connections = open_all(&server);
        connections
            .iter_mut()
            .for_each(|connection| queue(connection, lines));
        connections
    });
    let port = free_port().unwrap();
    follow(&server, port);
    let redirect = &*redirect_to(port);
    let both = b"*2\r\n+PONG\r\n$-1\r\n";
    let replies: [[&[u8]; 3]; 6] = [
        [redirect, both, both],
        [redirect, b"*1\r\n:0\r\n", b"*1\r\n:0\r\n"],
        [redirect, redirect, EXEC_READ_ONLY],
        [redirect, redirect, EXEC_READ_ONLY],
        [redirect, redirect, EXEC_READ_ONLY],
        [b"*1\r\n+PONG\r\n"; 3],
    ];
    for (connections, replies) in opened.iter_mut().zip(replies) {
        for (connection, reply) in connections.iter_mut().zip(replies) {
            run(connection, "EXEC", reply);
            run(connection, "PING", PONG);
        }
    }
}

#[test]
fn a_changed_key_comes_before_the_redirect() {
    let server = start_server();
    let mut able = open(&server, Able);
    let mut other = open(&server, Unable);
    run(&mut able, "WATCH key", OK);
    queue(&mut able, &["GET key"]);
    run(&mut other, "SET key value", OK);
    let port = free_port().unwrap();
    follow(&server, port);
    run(&mut able, "EXEC", b"*-1\r\n");
    run(&mut able, "GET key", &redirect_to(port));
}

#[test]
fn clients_that_wait_for_a_key() {
    let server = start_server();
    let mut waiting = open_all(&server);
    for connection in &mut waiting {
        connection.send(&request(&[b"BLPOP", b"list", b"0"]));
    }
    let [mut able, mut reader, mut unable] = open_all(&server);
    let read: &[&[u8]] = &[b"XREAD", b"BLOCK", b"0", b"STREAMS", b"stream", b"0"];
    for connection in [&mut able, &mut reader, &mut unable] {
        connection.send(&request(read));
    }
    let mut operator = server.connect("operator: ");
    wait_for(&mut operator, "INFO clients", "blocked_clients:6\r\n");
    run(&mut operator, "CONFIG RESETSTAT", OK);
    let port = free_port().unwrap();
    follow(&server, port);
    let redirect = redirect_to(port);
    for (connection, reply) in waiting.iter_mut().zip([&*redirect, &redirect, CHANGED]) {
        connection.expect_reply_within(reply, PATIENCE);
    }
    able.expect_reply_within(&redirect, PATIENCE);
    unable.expect_reply_within(CHANGED, PATIENCE);
    run(&mut able, "PING", PONG);
    run(&mut waiting[0], "PING", PONG);
    wait_for(&mut operator, "INFO clients", "blocked_clients:1\r\n");
    run(&mut operator, "REPLICAOF NO ONE", OK);
    operator.send(&request(&[b"XADD", b"stream", b"1-1", b"a", b"b"]));
    operator.expect_reply(b"$3\r\n1-1\r\n");
    let entry =
        b"*1\r\n*2\r\n$6\r\nstream\r\n*1\r\n*2\r\n$3\r\n1-1\r\n*2\r\n$1\r\na\r\n$1\r\nb\r\n";
    reader.expect_reply_within(entry, PATIENCE);
}

#[test]
fn redirects_are_counted() {
    let (server, redirect) = start_replica();
    let [mut able, _, mut operator] = open_all(&server);
    run(&mut operator, "CONFIG RESETSTAT", OK);
    run(&mut able, "GET key", &redirect);
    run(&mut able, "SET key value", &redirect);
    let errors = ask(&mut operator, "INFO errorstats");
    assert!(
        errors.contains("errorstat_REDIRECT:count=2\r\n"),
        "{errors}"
    );
    let commands = ask(&mut operator, "INFO commandstats");
    let line = commands
        .lines()
        .find(|line| line.starts_with("cmdstat_get:"));
    let line = line.unwrap();
    assert!(line.contains("calls=0,"), "{line}");
    assert!(line.contains("rejected_calls=1,failed_calls=0"), "{line}");
}

#[test]
fn a_pause_does_not_hold_redirects() {
    let (server, redirect) = start_replica();
    let [mut able, mut reader, mut operator] = open_all(&server);
    run(&mut operator, "CLIENT PAUSE 3600000 ALL", OK);
    run(&mut able, "GET key", &redirect);
    run(&mut reader, "SET key value", &redirect);
}

#[test]
fn a_write_that_a_pause_holds() {
    let server = start_server();
    let mut waiting = open_all(&server);
    let mut operator = server.connect("operator: ");
    run(&mut operator, "CLIENT PAUSE 3600000 WRITE", OK);
    for connection in &mut waiting {
        connection.send(&request(&[b"SET", b"key", b"value"]));
    }
    let port = free_port().unwrap();
    follow(&server, port);
    run(&mut operator, "CLIENT UNPAUSE", OK);
    let redirect = redirect_to(port);
    for (connection, reply) in waiting.iter_mut().zip([&*redirect, &redirect, READ_ONLY]) {
        connection.expect_reply_within(reply, PATIENCE);
    }
}

#[test]
fn after_a_failover() {
    let [old, new] = [start_server(), start_server()];
    follow(&new, old.port());
    let mut connections = open_all(&old);
    let mut operator = old.connect("operator: ");
    wait_for(&mut operator, "INFO replication", "state=online");
    let mut waiting = open(&old, Able);
    waiting.send(&request(&[b"BLPOP", b"list", b"0"]));
    wait_for(&mut operator, "INFO clients", "blocked_clients:1\r\n");
    run(&mut operator, "FAILOVER", OK);
    let redirect = redirect_to(new.port());
    waiting.expect_reply_within(&redirect, PATIENCE);
    wait_for(&mut operator, "INFO replication", "role:slave");
    for (connection, reply) in connections
        .iter_mut()
        .zip([&*redirect, &redirect, READ_ONLY])
    {
        run(connection, "SET key value", reply);
    }
}

#[test]
fn in_a_cluster() {
    let servers = start_cluster_with_replicas(1, &[0]);
    let port = servers[0].port();
    let redirect = &*redirect_to(port);
    let moved = format!("-MOVED 12539 127.0.0.1:{port}\r\n");
    let moved = moved.as_bytes();
    let [mut able, mut reader, mut unable] = open_all(&servers[1]);
    for (line, replies) in [
        ("GET key", [moved, MISSING, moved]),
        ("SET key value", [moved; 3]),
        ("EVAL_RO return{} 1 key", [moved, NOTHING, moved]),
        ("DBSIZE", [redirect, ZERO, ZERO]),
        ("KEYS *", [redirect, NOTHING, NOTHING]),
        ("EVAL_RO return{} 0", [redirect, NOTHING, NOTHING]),
        ("FLUSHALL", [redirect, READ_ONLY, READ_ONLY]),
        ("FUNCTION FLUSH", [redirect, READ_ONLY, READ_ONLY]),
        ("PING", [PONG; 3]),
        ("PUBLISH channel text", [ZERO; 3]),
    ] {
        run(&mut able, line, replies[0]);
        run(&mut reader, line, replies[1]);
        run(&mut unable, line, replies[2]);
    }
    run(&mut able, "MULTI", OK);
    run(&mut able, "DBSIZE", redirect);
    run(&mut able, "GET key", moved);
    run(&mut able, "EXEC", FAILED);
}

#[test]
fn a_transaction_from_before_in_a_cluster() {
    let servers = start_cluster_with_replicas(1, &[0]);
    let port = servers[1].port();
    let redirect = &*redirect_to(port);
    let moved = format!("-MOVED 12539 127.0.0.1:{port}\r\n");
    let moved = moved.as_bytes();
    let lines: [&[&str]; 3] = [&["DBSIZE"], &["DBSIZE", "GET key"], &["FLUSHALL"]];
    let mut opened = lines.map(|lines| {
        let mut connections = open_all(&servers[0]);
        connections
            .iter_mut()
            .for_each(|connection| queue(connection, lines));
        connections
    });
    let mut replica = servers[1].connect("replica: ");
    run(&mut replica, "CLUSTER FAILOVER", OK);
    let mut old = servers[0].connect("old: ");
    wait_for(&mut old, "INFO replication", "role:slave");
    let replies: [[&[u8]; 3]; 3] = [
        [redirect, b"*1\r\n:0\r\n", b"*1\r\n:0\r\n"],
        [moved, b"*2\r\n:0\r\n$-1\r\n", moved],
        [redirect, EXEC_READ_ONLY, EXEC_READ_ONLY],
    ];
    for (connections, replies) in opened.iter_mut().zip(replies) {
        for (connection, reply) in connections.iter_mut().zip(replies) {
            run(connection, "EXEC", reply);
        }
    }
}
