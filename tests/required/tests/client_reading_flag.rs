use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, on_connection, on_connections, request, run};

const LIMIT: Duration = Duration::from_secs(10);
const QUEUED: &[u8] = b"+QUEUED\r\n";
const RESET: &[u8] = b"+RESET\r\n";
const SUBSCRIBED: &[u8] = b"*3\r\n$9\r\nsubscribe\r\n$4\r\nflag\r\n:1\r\n";

fn read_text(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut start = Vec::new();
    while !start.ends_with(b"\r\n") {
        start.extend(connection.receive_exactly(1));
    }
    let start = String::from_utf8(start).unwrap();
    let length = start.trim_start_matches('$').trim_end().parse().unwrap();
    let text = connection.receive_exactly(length);
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn field<'a>(line: &'a str, name: &str) -> &'a str {
    let mut fields = line.trim_end().split(' ');
    let value = fields.find_map(|field| field.strip_prefix(name)?.strip_prefix('='));
    value.unwrap_or_else(|| panic!("no {name}= in {line:?}"))
}

fn id(connection: &mut Connection) -> String {
    let line = read_text(connection, "CLIENT INFO");
    field(&line, "id").into()
}

fn expect_flags(connection: &mut Connection, flags: &str) {
    let line = read_text(connection, "CLIENT INFO");
    assert_eq!(field(&line, "flags"), flags, "{line}");
}

fn wait_for_flags(asker: &mut Connection, id: &str, flags: &str) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let line = read_text(asker, &format!("CLIENT LIST ID {id}"));
        if field(&line, "flags") == flags {
            return;
        }
        assert!(Instant::now() < deadline, "not {flags} in {line}");
        sleep(Duration::from_millis(10));
    }
}

#[test]
fn readonly_sets_a_flag_until_readwrite() {
    on_connection(|connection| {
        run(connection, "READONLY", OK);
        expect_flags(connection, "r");
        run(connection, "PING", b"+PONG\r\n");
        expect_flags(connection, "r");
        run(connection, "READWRITE", OK);
        expect_flags(connection, "N");
    });
}

#[test]
fn reset_takes_the_flag_away() {
    on_connection(|connection| {
        run(connection, "READONLY", OK);
        expect_flags(connection, "r");
        run(connection, "RESET", RESET);
        expect_flags(connection, "N");
    });
}

#[test]
fn the_flag_comes_last() {
    on_connections(2, |connections| {
        let [reader, asker] = connections else {
            unreachable!()
        };
        let id = id(reader);
        run(reader, "READONLY", OK);
        run(reader, "MULTI", OK);
        run(reader, "PING", QUEUED);
        wait_for_flags(asker, &id, "xr");
        run(reader, "DISCARD", OK);
        run(reader, "SUBSCRIBE flag", SUBSCRIBED);
        wait_for_flags(asker, &id, "Pr");
    });
}

#[test]
fn client_list_finds_clients_by_the_flag() {
    on_connections(2, |connections| {
        let [reader, asker] = connections else {
            unreachable!()
        };
        let id = id(reader);
        run(reader, "READONLY", OK);
        let found = read_text(asker, &format!("CLIENT LIST ID {id} FLAGS r"));
        assert_eq!(field(&found, "id"), id);
        let found = read_text(asker, &format!("CLIENT LIST ID {id} NOT-FLAGS r"));
        assert_eq!(found, "");
    });
}
