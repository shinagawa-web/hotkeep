use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, start_server_with};

const NONE: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const THREE: &[u8] = b":3\r\n";
const MISSING: &[u8] = b"$-1\r\n";
const PATIENCE: Duration = Duration::from_secs(10);
const LINES: [&str; 24] = [
    "EXISTS key",
    "TOUCH key",
    "TYPE key",
    "TTL key",
    "PEXPIRETIME key",
    "STRLEN key",
    "GETRANGE key 0 -1",
    "GETEX key",
    "SET key value XX",
    "PERSIST key",
    "EXPIRE key 100",
    "DUMP key",
    "OBJECT ENCODING key",
    "COPY key other",
    "RENAME key other",
    "SORT key",
    "BITCOUNT key",
    "LLEN key",
    "LRANGE key 0 -1",
    "HGET key field",
    "HGETALL key",
    "SCARD key",
    "ZSCORE key member",
    "XLEN key",
];

fn start() -> (OwnServer, Connection) {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let mut connection = server.connect("");
    run(&mut connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    (server, connection)
}

fn set_ended(connection: &mut Connection, keys: &[&str]) {
    for key in keys {
        run(connection, &format!("SET {key} value PX 20"), OK);
    }
    sleep(Duration::from_millis(40));
}

fn answer(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let end = bulk(b"end of the reply");
    connection.send(&request(&words));
    connection.send(&request(&[b"PING", b"end of the reply"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
    String::from_utf8_lossy(&reply).into_owned()
}

fn wait_for(connection: &mut Connection, line: &str, wanted: &str) {
    let deadline = Instant::now() + PATIENCE;
    while !answer(connection, line).contains(wanted) {
        assert!(Instant::now() < deadline, "{line} never shows {wanted}");
        sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_read_removes_an_ended_key() {
    let (_server, mut connection) = start();
    for line in LINES {
        println!("{line}");
        set_ended(&mut connection, &["key"]);
        run(&mut connection, "DBSIZE", ONE);
        answer(&mut connection, line);
        run(&mut connection, "DBSIZE", NONE);
    }
    let count = format!("\r\nexpired_keys:{}\r\n", LINES.len());
    assert!(answer(&mut connection, "INFO stats").contains(&count));
}

#[test]
fn a_read_of_many_keys_removes_only_the_ended_ones() {
    let (_server, mut connection) = start();
    run(&mut connection, "MSET {a}1 1 {a}2 2 {a}3 3", OK);
    set_ended(&mut connection, &["{a}4", "{a}5", "{a}6"]);
    let line = "EXISTS {a}4 {a}1 {a}5 {a}2 {a}6 {a}3 {a}4";
    run(&mut connection, line, THREE);
    run(&mut connection, "DBSIZE", THREE);
    run(
        &mut connection,
        "MGET {a}1 {a}4",
        b"*2\r\n$1\r\n1\r\n$-1\r\n",
    );
}

#[test]
fn a_read_of_an_ended_key_stops_a_transaction_that_watches_it() {
    let (server, mut connection) = start();
    let mut other = server.connect("other: ");
    run(&mut connection, "SET key value PX 1000", OK);
    run(&mut connection, "WATCH key", OK);
    sleep(Duration::from_millis(1020));
    run(&mut other, "GET key", MISSING);
    run(&mut other, "DBSIZE", NONE);
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "PING", b"+QUEUED\r\n");
    run(&mut connection, "EXEC", b"*-1\r\n");
}

#[test]
fn only_a_read_on_the_primary_removes_an_ended_key_of_a_replica() {
    let (first, mut primary) = start();
    let (_second, mut replica) = start();
    let follow = format!("REPLICAOF 127.0.0.1 {}", first.port());
    run(&mut replica, &follow, OK);
    wait_for(&mut replica, "INFO replication", "master_link_status:up");
    set_ended(&mut primary, &["key"]);
    wait_for(&mut replica, "DBSIZE", ":1\r\n");
    run(&mut replica, "GET key", MISSING);
    run(&mut replica, "EXISTS key", NONE);
    run(&mut replica, "DBSIZE", ONE);
    run(&mut primary, "TYPE key", b"+none\r\n");
    wait_for(&mut replica, "DBSIZE", ":0\r\n");
}
