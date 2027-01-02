use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, array, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const PONG: &[u8] = b"+PONG\r\n";
const REFUSED: &str = "-ERR max number of clients reached\r\n";
const OURS: &str = "127.0.0.1/32";
const OTHERS: &str = "192.0.2.1/32";

fn set(connection: &mut Connection, name: &str, value: &str) {
    let words = ["CONFIG", "SET", name, value].map(str::as_bytes);
    println!("{name} {value:?}");
    connection.send(&request(&words));
    connection.expect_reply(OK);
}

fn expect_setting(connection: &mut Connection, name: &str, value: &str) {
    let shown = array(&[name, value]);
    run(connection, &format!("CONFIG GET {name}"), &shown);
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap()
}

fn information(connection: &mut Connection, field: &str) -> usize {
    connection.send(&request(&[b"INFO"]));
    let start = read_line(connection);
    let length: usize = start[1..].trim_end().parse().unwrap();
    let text = String::from_utf8(connection.receive_exactly(length + 2)).unwrap();
    let mut fields = text.lines().filter_map(|line| line.split_once(':'));
    let found = fields.find(|(name, _)| *name == field);
    found.expect(field).1.parse().unwrap()
}

fn wait_for(connection: &mut Connection, field: &str, wanted: usize) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let found = information(connection, field);
        if found == wanted {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{field} is {found}, not {wanted}"
        );
        sleep(PAUSE);
    }
}

fn start_with(limit: &str, reserved: &str, subnets: &str) -> (OwnServer, Connection) {
    let server = start_server();
    let mut connection = enter(&server);
    wait_for(&mut connection, "connected_clients", 1);
    set(&mut connection, "maxclients", limit);
    set(&mut connection, "maxclients-reserved", reserved);
    set(&mut connection, "priority-subnets", subnets);
    (server, connection)
}

fn enter(server: &OwnServer) -> Connection {
    let mut connection = server.connect("let in: ");
    run(&mut connection, "PING", PONG);
    connection
}

fn expect_refused(server: &OwnServer) {
    let (received, closed) = server.connect("refused: ").receive_for(LIMIT);
    assert_eq!(String::from_utf8(received).unwrap(), REFUSED);
    assert!(closed, "the connection is still open");
}

#[test]
fn subnets_are_kept_as_written() {
    let server = start_server();
    let mut connection = server.connect("");
    expect_setting(&mut connection, "priority-subnets", "");
    for subnets in [
        "127.0.0.1/32 10.0.0.0/8",
        "::1/128,2001:db8::/32",
        "127.0.0.1 ::1",
        " 127.0.0.1,, \t::ffff:10.0.0.1/104 ",
        "0.0.0.0/0",
        " , ",
        "",
    ] {
        set(&mut connection, "priority-subnets", subnets);
        expect_setting(&mut connection, "priority-subnets", subnets);
    }
}

#[test]
fn wrong_subnets_change_nothing() {
    let server = start_server();
    let mut connection = server.connect("");
    set(&mut connection, "priority-subnets", OURS);
    let error = "-ERR CONFIG SET failed (possibly related to argument 'priority-subnets') - \
        Invalid IP address or CIDR subnet in priority-subnets\r\n";
    for subnets in [
        "127.0.0.1/99",
        "127.0.0.1/33",
        "::1/129",
        "127.0.0.1/-1",
        "127.0.0.1/",
        "127.0.0.1/8x",
        "invalid/24",
        "/24",
        "127.0.0",
        "localhost",
        "10.0.0.0/8 unknown",
    ] {
        println!("{subnets}");
        let words = ["CONFIG", "SET", "priority-subnets", subnets];
        connection.send(&request(&words.map(str::as_bytes)));
        connection.expect_reply(error.as_bytes());
        expect_setting(&mut connection, "priority-subnets", OURS);
    }
}

#[test]
fn reserved_places_may_be_more_than_all() {
    let server = start_server();
    let mut connection = server.connect("");
    expect_setting(&mut connection, "maxclients-reserved", "0");
    for count in ["100", "20000", "4294967295", "0"] {
        set(&mut connection, "maxclients-reserved", count);
        expect_setting(&mut connection, "maxclients-reserved", count);
    }
    let error = "-ERR CONFIG SET failed (possibly related to argument 'maxclients-reserved') - ";
    for (count, reason) in [
        ("-1", "argument must be between 0 and 4294967295 inclusive"),
        (
            "4294967296",
            "argument must be between 0 and 4294967295 inclusive",
        ),
        ("abc", "argument couldn't be parsed into an integer"),
    ] {
        let line = format!("CONFIG SET maxclients-reserved {count}");
        run(
            &mut connection,
            &line,
            format!("{error}{reason}\r\n").as_bytes(),
        );
        expect_setting(&mut connection, "maxclients-reserved", "0");
    }
}

#[test]
fn reserved_places_are_for_preferred_clients() {
    let (server, mut first) = start_with("4", "2", OTHERS);
    let second = enter(&server);
    expect_refused(&server);
    set(&mut first, "priority-subnets", OURS);
    let third = enter(&server);
    let _fourth = enter(&server);
    assert_eq!(information(&mut first, "connected_priority_clients"), 2);
    expect_refused(&server);
    drop(third);
    wait_for(&mut first, "connected_priority_clients", 1);
    drop(second);
    wait_for(&mut first, "connected_clients", 2);
    set(&mut first, "priority-subnets", OTHERS);
    let _second = enter(&server);
    expect_refused(&server);
}

#[test]
fn preferred_clients_stay_preferred() {
    let (server, mut first) = start_with("10", "2", OURS);
    let second = enter(&server);
    set(&mut first, "priority-subnets", "");
    assert_eq!(information(&mut first, "connected_priority_clients"), 1);
    drop(second);
    wait_for(&mut first, "connected_priority_clients", 0);
}

#[test]
fn nothing_is_reserved_without_both_settings() {
    for (reserved, subnets) in [("2", ""), ("2", " , "), ("0", OTHERS)] {
        let (server, mut first) = start_with("3", reserved, subnets);
        let _second = enter(&server);
        let _third = enter(&server);
        expect_refused(&server);
        assert_eq!(information(&mut first, "connected_priority_clients"), 0);
    }
}

#[test]
fn all_places_are_reserved() {
    let (server, mut first) = start_with("3", "10", OTHERS);
    expect_refused(&server);
    set(&mut first, "priority-subnets", OURS);
    let _second = enter(&server);
    let _third = enter(&server);
    expect_refused(&server);
}

#[test]
fn refused_clients_are_counted() {
    let (server, mut first) = start_with("2", "1", OTHERS);
    expect_refused(&server);
    set(&mut first, "priority-subnets", OURS);
    let _second = enter(&server);
    expect_refused(&server);
    assert_eq!(information(&mut first, "rejected_connections"), 2);
    assert_eq!(information(&mut first, "rejected_priority_connections"), 1);
    run(&mut first, "CONFIG RESETSTAT", OK);
    assert_eq!(information(&mut first, "rejected_connections"), 0);
    assert_eq!(information(&mut first, "rejected_priority_connections"), 0);
    assert_eq!(information(&mut first, "connected_priority_clients"), 1);
}

#[test]
fn ways_to_write_our_address() {
    let (server, mut first) = start_with("10", "1", "");
    for (subnets, is_ours) in [
        ("127.0.0.1", true),
        ("127.255.0.0/8", true),
        ("126.0.0.0/7", true),
        ("128.0.0.0/1", false),
        ("0.0.0.0/0", true),
        ("::ffff:127.0.0.1", true),
        ("::ffff:127.0.0.0/104", true),
        ("::ffff:10.0.0.0/104", false),
        ("::/0", false),
        ("::1", false),
        ("127.0.0.2", false),
        ("192.0.2.1,127.0.0.0/30", true),
    ] {
        set(&mut first, "priority-subnets", subnets);
        let entered = enter(&server);
        let found = information(&mut first, "connected_priority_clients");
        assert_eq!(found, usize::from(is_ours), "{subnets}");
        drop(entered);
        wait_for(&mut first, "connected_clients", 1);
    }
}
