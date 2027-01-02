use std::collections::BTreeSet;
use support::{Connection, OK, on_connection, on_connections, request, run, start_server};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const ARGUMENTS: &[u8] = b"-ERR wrong number of arguments for 'client|capa' command\r\n";
const NOT_IN_SCRIPTS: &[u8] = b"-ERR This Valkey command is not allowed from script\r\n";

fn read_text(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut start = Vec::new();
    while !start.ends_with(b"\r\n") {
        start.extend(connection.receive_exactly(1));
    }
    let start = String::from_utf8(start).unwrap();
    let length = start.strip_prefix(['$', '=']).map(str::trim_end);
    let length = length.unwrap_or_else(|| panic!("{line} was answered {start:?}"));
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn field<'a>(line: &'a str, name: &str) -> &'a str {
    let mut fields = line.trim_end().split(' ');
    let value = fields.find_map(|field| field.strip_prefix(name)?.strip_prefix('='));
    value.unwrap_or_else(|| panic!("no {name}= in {line:?}"))
}

fn expect_capa(connection: &mut Connection, capa: &str) {
    let line = read_text(connection, "CLIENT INFO");
    assert_eq!(field(&line, "capa"), capa, "{line}");
}

fn id(connection: &mut Connection) -> String {
    field(&read_text(connection, "CLIENT INFO"), "id").into()
}

fn listed(asker: &mut Connection, filters: &str) -> BTreeSet<String> {
    let list = read_text(asker, &format!("CLIENT LIST {filters}"));
    list.lines().map(|line| field(line, "id").into()).collect()
}

fn ids(ids: &[&String]) -> BTreeSet<String> {
    ids.iter().map(|id| id.to_string()).collect()
}

#[test]
fn redirect_is_shown() {
    for line in [
        "CLIENT CAPA REDIRECT",
        "client capa redirect",
        "Client Capa Redirect",
    ] {
        on_connection(|connection| {
            expect_capa(connection, "");
            run(connection, line, OK);
            expect_capa(connection, "r");
            run(connection, line, OK);
            expect_capa(connection, "r");
        });
    }
}

#[test]
fn the_field_comes_after_the_flags() {
    on_connection(|connection| {
        let line = read_text(connection, "CLIENT INFO");
        assert!(line.contains(" flags=N capa= db=0 "), "{line}");
        run(connection, "CLIENT CAPA REDIRECT", OK);
        let line = read_text(connection, "CLIENT INFO");
        assert!(line.contains(" flags=N capa=r db=0 "), "{line}");
    });
}

#[test]
fn unknown_words_are_accepted() {
    on_connection(|connection| {
        run(connection, "CLIENT CAPA nope", OK);
        run(connection, "CLIENT CAPA ", OK);
        run(connection, "CLIENT CAPA r", OK);
        expect_capa(connection, "");
        run(connection, "CLIENT CAPA nope redirect more", OK);
        expect_capa(connection, "r");
        run(connection, "CLIENT CAPA nope", OK);
        expect_capa(connection, "r");
    });
}

#[test]
fn without_a_word() {
    on_connection(|connection| {
        run(connection, "CLIENT CAPA", ARGUMENTS);
        run(connection, "client capa", ARGUMENTS);
        expect_capa(connection, "");
    });
}

#[test]
fn reset_keeps_it() {
    on_connection(|connection| {
        run(connection, "CLIENT CAPA REDIRECT", OK);
        run(connection, "RESET", b"+RESET\r\n");
        expect_capa(connection, "r");
    });
}

#[test]
fn in_a_transaction() {
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        run(connection, "CLIENT CAPA REDIRECT", QUEUED);
        run(connection, "EXEC", b"*1\r\n+OK\r\n");
        expect_capa(connection, "r");
    });
}

#[test]
fn a_script_may_not_call_it() {
    on_connection(|connection| {
        let script = b"return redis.pcall('client', 'capa', 'redirect')";
        connection.send(&request(&[b"EVAL", script, b"0"]));
        connection.expect_reply(NOT_IN_SCRIPTS);
        expect_capa(connection, "");
    });
}

#[test]
fn client_list_finds_clients_by_it() {
    on_connections(2, |connections| {
        let [able, asker] = connections else {
            unreachable!()
        };
        run(able, "CLIENT CAPA REDIRECT", OK);
        let (able, own) = (id(able), id(asker));
        let both = format!("ID {able} {own}");
        assert_eq!(listed(asker, &format!("{both} CAPA r")), ids(&[&able]));
        assert_eq!(listed(asker, &format!("{both} capa rr")), ids(&[&able]));
        assert_eq!(listed(asker, &format!("{both} NOT-CAPA r")), ids(&[&own]));
        assert_eq!(listed(asker, &format!("{both} CAPA r NOT-CAPA r")).len(), 0);
        assert_eq!(listed(asker, &format!("CAPA  {both}")), ids(&[&able, &own]));
        assert_eq!(listed(asker, &format!("NOT-CAPA  {both}")).len(), 0);
    });
}

#[test]
fn wrong_filters() {
    on_connection(|connection| {
        for command in ["LIST", "KILL"] {
            for (filter, place) in [("CAPA", "provided"), ("NOT-CAPA", "NOT-CAPA")] {
                for value in ["x", "rx", "R", "redirect", "a\nb"] {
                    let shown = value.replace('\n', " ");
                    let error =
                        format!("-ERR Unknown capa found in the {place} filter: {shown}\r\n");
                    let line = format!("CLIENT {command} {filter} {value}");
                    run(connection, &line, error.as_bytes());
                }
            }
        }
        run(connection, "CLIENT LIST CAPA", SYNTAX);
        run(connection, "CLIENT LIST NOT-CAPA", SYNTAX);
        run(connection, "CLIENT KILL CAPA", b"-ERR No such client\r\n");
    });
}

#[test]
fn client_kill_finds_clients_by_it() {
    let server = start_server();
    let mut able = server.connect("able: ");
    let mut unable = server.connect("unable: ");
    let mut asker = server.connect("asker: ");
    run(&mut able, "CLIENT CAPA REDIRECT", OK);
    run(&mut unable, "PING", b"+PONG\r\n");
    run(&mut asker, "CLIENT KILL CAPA r NOT-CAPA r", b":0\r\n");
    let (other, own) = (id(&mut unable), id(&mut asker));
    run(&mut asker, "CLIENT KILL CAPA r", b":1\r\n");
    assert_eq!(listed(&mut asker, "TYPE normal"), ids(&[&other, &own]));
    run(&mut unable, "PING", b"+PONG\r\n");
    run(&mut asker, "CLIENT CAPA REDIRECT", OK);
    run(&mut asker, "CLIENT KILL NOT-CAPA r", b":1\r\n");
    assert_eq!(listed(&mut asker, "TYPE normal"), ids(&[&own]));
}
