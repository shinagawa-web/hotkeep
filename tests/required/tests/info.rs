use support::{Connection, MISSING, bulk, exchange, get, on_connection, request, set};

const NO_LINES: &[u8] = b"$0\r\n\r\n";
const RESP3_NO_LINES: &[u8] = b"=4\r\ntxt:\r\n";

fn hello_3(connection: &mut Connection) {
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"end of hello"]));
    let end = bulk(b"end of hello");
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
    assert!(
        reply.starts_with(b"%"),
        "HELLO 3 was answered \"{}\"",
        reply.escape_ascii()
    );
}

fn read_text(connection: &mut Connection, kind: char) -> String {
    let mut start = String::new();
    while !start.ends_with('\n') {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start
        .strip_prefix(kind)
        .and_then(|rest| rest.strip_suffix("\r\n"))
        .and_then(|digits| digits.parse().ok());
    let Some(length) = length else {
        panic!("the reply starts with {start:?} and not with {kind} and a length");
    };
    let text = String::from_utf8(connection.receive_exactly(length)).unwrap();
    connection.expect_reply(b"\r\n");
    text
}

fn check_lines(text: &str) {
    assert!(text.starts_with("# "), "no header at the start: {text:?}");
    assert!(text.ends_with("\r\n"), "no line end at the end: {text:?}");
    let mut header = "";
    let mut loading = Vec::new();
    for line in text.split_terminator("\r\n") {
        assert!(!line.contains(['\r', '\n']), "wrong line end: {line:?}");
        if line.starts_with("# ") {
            header = line;
        } else if !line.is_empty() {
            let name = line.split_once(':').map(|(name, _)| name);
            assert!(name.is_some_and(|name| !name.is_empty()), "{line:?}");
            if name == Some("loading") {
                loading.push((header, line));
            }
        }
    }
    assert_eq!(loading, [("# Persistence", "loading:0")], "{text:?}");
}

fn check_all(connection: &mut Connection, request: &[u8]) {
    connection.send(request);
    check_lines(&read_text(connection, '$'));
}

fn check_persistence(connection: &mut Connection, request: &[u8]) {
    connection.send(request);
    let text = read_text(connection, '$');
    check_lines(&text);
    assert_eq!(text.matches("# ").count(), 1, "{text:?}");
}

#[test]
fn without_section() {
    on_connection(|connection| check_all(connection, b"*1\r\n$4\r\nINFO\r\n"));
}

#[test]
fn section_persistence() {
    on_connection(|connection| {
        check_persistence(connection, b"*2\r\n$4\r\nINFO\r\n$11\r\npersistence\r\n");
    });
}

#[test]
fn unknown_section() {
    on_connection(|connection| {
        exchange(connection, b"*2\r\n$4\r\nINFO\r\n$4\r\nnope\r\n", NO_LINES);
    });
}

#[test]
fn after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        for command in [&[b"INFO".as_slice()][..], &[b"INFO", b"persistence"]] {
            connection.send(&request(command));
            let text = read_text(connection, '=');
            check_lines(text.strip_prefix("txt:").unwrap());
        }
        exchange(connection, &request(&[b"INFO", b"nope"]), RESP3_NO_LINES);
    });
}

#[test]
fn lower_and_mixed_case() {
    on_connection(|connection| {
        for name in [b"info", b"InFo"] {
            check_all(connection, &request(&[name]));
            check_persistence(connection, &request(&[name, b"PERSISTENCE"]));
            check_persistence(connection, &request(&[name, b"PerSistence"]));
            exchange(connection, &request(&[name, b"Nope"]), NO_LINES);
        }
    });
}

#[test]
fn inline() {
    on_connection(|connection| {
        check_all(connection, b"INFO\r\n");
        check_all(connection, b"info\n");
        check_persistence(connection, b"INFO persistence\r\n");
        check_persistence(connection, b"Info Persistence\n");
        exchange(connection, b"INFO nope\r\n", NO_LINES);
    });
}

#[test]
fn between_other_commands() {
    on_connection(|connection| {
        get(connection, b"between", MISSING);
        check_all(connection, &request(&[b"INFO"]));
        set(connection, b"between", b"value");
        check_persistence(connection, &request(&[b"INFO", b"persistence"]));
        get(connection, b"between", &bulk(b"value"));
    });
}

#[test]
fn pipeline() {
    let requests = [
        request(&[b"SET", b"pipeline", b"value"]),
        request(&[b"INFO"]),
        request(&[b"GET", b"pipeline"]),
        request(&[b"INFO", b"nope"]),
        b"INFO persistence\r\n".to_vec(),
        request(&[b"PING"]),
    ];
    on_connection(|connection| {
        connection.send(&requests.concat());
        connection.expect_reply(b"+OK\r\n");
        check_lines(&read_text(connection, '$'));
        connection.expect_reply(b"$5\r\nvalue\r\n");
        connection.expect_reply(NO_LINES);
        check_lines(&read_text(connection, '$'));
        connection.expect_reply(b"+PONG\r\n");
    });
}
