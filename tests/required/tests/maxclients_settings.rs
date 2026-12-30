use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, array, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const REFUSED: &str = "-ERR max number of clients reached\r\n";
const PONG: &[u8] = b"+PONG\r\n";

fn information(connection: &mut Connection, section: &str) -> String {
    connection.send(&request(&[b"INFO", section.as_bytes()]));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn number(connection: &mut Connection, section: &str, name: &str) -> u64 {
    let text = information(connection, section);
    let mut lines = text.lines().filter_map(|line| line.split_once(':'));
    let found = lines.find(|(field, _)| *field == name);
    let Some((_, value)) = found else {
        panic!("INFO has no {name}: {text:?}");
    };
    value.parse().unwrap()
}

fn wait_for(connection: &mut Connection, section: &str, name: &str, wanted: u64) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let found = number(connection, section, name);
        if found == wanted {
            return;
        }
        assert!(Instant::now() < deadline, "{name} is {found}, not {wanted}");
        sleep(PAUSE);
    }
}

fn expect_limit(connection: &mut Connection, limit: &str) {
    let reply = array(&[b"maxclients", limit.as_bytes()]);
    run(connection, "CONFIG GET maxclients", &reply);
}

fn set_limit(connection: &mut Connection, limit: &str) {
    run(connection, &format!("CONFIG SET maxclients {limit}"), OK);
}

fn expect_refused(server: &OwnServer) {
    let (received, closed) = server.connect("refused: ").receive_for(LIMIT);
    assert_eq!(String::from_utf8(received).unwrap(), REFUSED);
    assert!(closed, "the connection is still open");
}

fn check_errors(values: &[&str], reason: &str) {
    let server = start_server();
    let connection = &mut server.connect("");
    set_limit(connection, "77");
    let error = format!(
        "-ERR CONFIG SET failed (possibly related to argument 'maxclients') - {reason}\r\n"
    );
    for value in values {
        connection.send(&request(&[
            b"CONFIG",
            b"SET",
            b"maxclients",
            value.as_bytes(),
        ]));
        connection.expect_reply(error.as_bytes());
        expect_limit(connection, "77");
    }
}

#[test]
fn the_limit_is_10000_at_the_start() {
    let server = start_server();
    let connection = &mut server.connect("");
    expect_limit(connection, "10000");
    let reply = array(&[&b"maxclients"[..], b"10000"]);
    run(connection, "config get MAXCLIENTS", &reply);
    run(connection, "CONFIG GET maxclient?", &reply);
}

#[test]
fn a_new_limit_is_shown() {
    let server = start_server();
    let connection = &mut server.connect("");
    let other = &mut server.connect("other: ");
    run(other, "PING", b"+PONG\r\n");
    for limit in ["1", "100", "9000", "10000"] {
        set_limit(connection, limit);
        expect_limit(connection, limit);
        expect_limit(other, limit);
    }
    run(connection, "config set MaxClients 50", OK);
    expect_limit(connection, "50");
}

#[test]
fn numbers_out_of_range() {
    check_errors(
        &["0", "-1", "-10000", "4294967296", "9223372036854775807"],
        "argument must be between 1 and 4294967295 inclusive",
    );
}

#[test]
fn values_that_are_no_numbers() {
    check_errors(
        &[
            "",
            "abc",
            "1.5",
            " 5",
            "5 ",
            "+5",
            "05",
            "1k",
            "10mb",
            "99999999999999999999",
        ],
        "argument couldn't be parsed into an integer",
    );
}

#[test]
fn the_limit_given_twice() {
    let server = start_server();
    let connection = &mut server.connect("");
    set_limit(connection, "77");
    run(
        connection,
        "CONFIG SET maxclients 5 maxclients 6",
        b"-ERR CONFIG SET failed (possibly related to argument 'maxclients') - duplicate parameter\r\n",
    );
    expect_limit(connection, "77");
}

#[test]
fn the_limit_with_another_setting() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(
        connection,
        "CONFIG SET maxclients 60 maxmemory-policy allkeys-lru",
        OK,
    );
    expect_limit(connection, "60");
    let policy = array(&[&b"maxmemory-policy"[..], b"allkeys-lru"]);
    run(connection, "CONFIG GET maxmemory-policy", &policy);
    run(
        connection,
        "CONFIG SET maxclients 5 maxmemory abc",
        b"-ERR CONFIG SET failed (possibly related to argument 'maxmemory') - argument must be a memory value\r\n",
    );
    expect_limit(connection, "60");
    run(connection, "SET key v", OK);
}

#[test]
fn the_limit_in_info() {
    let server = start_server();
    let connection = &mut server.connect("");
    assert_eq!(number(connection, "clients", "maxclients"), 10_000);
    set_limit(connection, "123");
    assert_eq!(number(connection, "clients", "maxclients"), 123);
    run(connection, "CONFIG RESETSTAT", OK);
    assert_eq!(number(connection, "clients", "maxclients"), 123);
    expect_limit(connection, "123");
}

#[test]
fn refused_connections_are_counted() {
    let server = start_server();
    let connection = &mut server.connect("");
    assert_eq!(number(connection, "stats", "rejected_connections"), 0);
    wait_for(connection, "clients", "connected_clients", 1);
    set_limit(connection, "1");
    for refused in 1..=5 {
        expect_refused(&server);
        wait_for(connection, "stats", "rejected_connections", refused);
    }
    set_limit(connection, "2");
    run(&mut server.connect("let in: "), "PING", PONG);
    assert_eq!(number(connection, "stats", "rejected_connections"), 5);
}

#[test]
fn resetstat_sets_the_refused_connections_to_zero() {
    let server = start_server();
    let connection = &mut server.connect("");
    wait_for(connection, "clients", "connected_clients", 1);
    set_limit(connection, "1");
    for _ in 0..3 {
        expect_refused(&server);
    }
    wait_for(connection, "stats", "rejected_connections", 3);
    run(connection, "CONFIG RESETSTAT", OK);
    assert_eq!(number(connection, "stats", "rejected_connections"), 0);
    expect_refused(&server);
    wait_for(connection, "stats", "rejected_connections", 1);
    run(connection, "GET key", MISSING);
}

#[test]
fn refused_connections_are_not_received_and_not_connected() {
    let server = start_server();
    let connection = &mut server.connect("");
    wait_for(connection, "clients", "connected_clients", 1);
    set_limit(connection, "1");
    run(connection, "CONFIG RESETSTAT", OK);
    for _ in 0..3 {
        expect_refused(&server);
    }
    wait_for(connection, "stats", "rejected_connections", 3);
    wait_for(connection, "clients", "connected_clients", 1);
    assert_eq!(number(connection, "stats", "total_connections_received"), 0);
}
