use std::net::SocketAddr;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, bulk, on_connection, on_connections, request, run, start_server};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const LIMIT: Duration = Duration::from_secs(10);
const ORDER: [&str; 19] = [
    "id", "addr", "laddr", "fd", "name", "age", "idle", "flags", "db", "sub", "psub", "ssub",
    "multi", "watch", "cmd", "user", "resp", "lib-name", "lib-ver",
];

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

fn id(connection: &mut Connection) -> u64 {
    let line = read_text(connection, "CLIENT INFO");
    field(&line, "id").parse().unwrap()
}

fn hello_3(connection: &mut Connection) {
    connection.send(&[request(&[b"HELLO", b"3"]), request(&[b"PING"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(b"+PONG\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
}

fn subscribed(kind: &str, channel: &str, count: usize) -> Vec<u8> {
    let (kind_length, length) = (kind.len(), channel.len());
    format!("*3\r\n${kind_length}\r\n{kind}\r\n${length}\r\n{channel}\r\n:{count}\r\n").into()
}

fn line_of(asker: &mut Connection, id: u64) -> String {
    let id = id.to_string();
    let list = read_text(asker, "CLIENT LIST");
    let line = list.lines().find(|line| field(line, "id") == id);
    line.unwrap_or_else(|| panic!("no line with id={id} in {list:?}"))
        .into()
}

fn check_fields(line: &str, expected: &[(&str, &str)]) {
    for (name, value) in expected {
        assert_eq!(field(line, name), *value, "{name} in {line:?}");
    }
}

fn wait_for(asker: &mut Connection, id: u64, expected: &[(&str, &str)]) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let line = line_of(asker, id);
        if expected
            .iter()
            .all(|(name, value)| field(&line, name) == *value)
        {
            return;
        }
        assert!(Instant::now() < deadline, "{expected:?} is not in {line:?}");
        sleep(Duration::from_millis(10));
    }
}

fn names(line: &str) -> Vec<&str> {
    let fields = line.trim_end().split(' ');
    let names = fields.map(|field| field.split_once('=').unwrap().0);
    names.filter(|name| ORDER.contains(name)).collect()
}

#[test]
fn fields_are_in_the_order_of_valkey() {
    on_connection(|connection| {
        let info = read_text(connection, "CLIENT INFO");
        assert_eq!(names(&info), ORDER, "{info}");
        let list = read_text(connection, "CLIENT LIST");
        for line in list.lines() {
            assert_eq!(names(line), ORDER, "{line}");
        }
    });
}

#[test]
fn a_new_client() {
    on_connection(|connection| {
        let line = read_text(connection, "CLIENT INFO");
        let expected = [
            ("name", ""),
            ("flags", "N"),
            ("db", "0"),
            ("sub", "0"),
            ("psub", "0"),
            ("ssub", "0"),
            ("multi", "-1"),
            ("watch", "0"),
            ("cmd", "client|info"),
            ("user", "default"),
            ("resp", "2"),
            ("lib-name", ""),
            ("lib-ver", ""),
        ];
        check_fields(&line, &expected);
        for name in ["id", "fd", "age", "idle"] {
            let value = field(&line, name);
            assert!(value.parse::<u64>().is_ok(), "{name} in {line:?}");
        }
    });
}

#[test]
fn addresses_of_both_sides() {
    let server = start_server();
    let mut first = server.connect("first: ");
    let mut second = server.connect("second: ");
    let ids = [id(&mut first), id(&mut second)];
    let own = format!("127.0.0.1:{}", server.port());
    let lines = ids.map(|id| line_of(&mut first, id));
    let addresses = lines.each_ref().map(|line| {
        assert_eq!(field(line, "laddr"), own, "{line}");
        let address: SocketAddr = field(line, "addr").parse().unwrap();
        assert!(address.ip().is_loopback(), "{line}");
        assert_ne!(address.port(), server.port(), "{line}");
        address
    });
    assert_ne!(addresses[0], addresses[1]);
}

#[test]
fn each_client_has_its_own_fd() {
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        let ids = [id(first), id(second)];
        let numbers = ids.map(|id| {
            let line = line_of(first, id);
            field(&line, "fd").parse::<u64>().unwrap()
        });
        assert_ne!(numbers[0], numbers[1]);
        let line = read_text(second, "CLIENT INFO");
        assert_eq!(field(&line, "fd"), numbers[1].to_string());
    });
}

#[test]
fn age_and_idle_grow() {
    on_connections(2, |connections| {
        let [asker, quiet] = connections else {
            unreachable!()
        };
        let id = id(quiet);
        let deadline = Instant::now() + LIMIT;
        loop {
            let line = line_of(asker, id);
            let [age, idle] =
                ["age", "idle"].map(|name| field(&line, name).parse::<u64>().unwrap());
            assert!(age >= idle, "{line}");
            if idle >= 1 {
                break;
            }
            assert!(Instant::now() < deadline, "{line}");
            sleep(Duration::from_millis(50));
        }
        let line = read_text(quiet, "CLIENT INFO");
        assert_eq!(field(&line, "idle"), "0", "{line}");
        assert_ne!(field(&line, "age"), "0", "{line}");
    });
}

#[test]
fn name_library_and_database() {
    on_connections(2, |connections| {
        let [asker, other] = connections else {
            unreachable!()
        };
        let id = id(other);
        run(other, "CLIENT SETNAME app", OK);
        run(other, "CLIENT SETINFO LIB-NAME lib(x_v1)", OK);
        run(other, "CLIENT SETINFO LIB-VER 1.2.3", OK);
        run(other, "SELECT 3", OK);
        let mut expected = [
            ("name", "app"),
            ("lib-name", "lib(x_v1)"),
            ("lib-ver", "1.2.3"),
            ("db", "3"),
            ("cmd", "select"),
        ];
        check_fields(&line_of(asker, id), &expected);
        expected[4].1 = "client|info";
        check_fields(&read_text(other, "CLIENT INFO"), &expected);
        run(other, "RESET", b"+RESET\r\n");
        let expected = [
            ("name", ""),
            ("lib-name", "lib(x_v1)"),
            ("lib-ver", "1.2.3"),
            ("db", "0"),
            ("cmd", "reset"),
        ];
        check_fields(&line_of(asker, id), &expected);
        run(other, "CLIENT SETINFO LIB-NAME ", OK);
        check_fields(
            &line_of(asker, id),
            &[("lib-name", ""), ("lib-ver", "1.2.3")],
        );
    });
}

#[test]
fn a_client_in_a_transaction() {
    on_connections(2, |connections| {
        let [asker, other] = connections else {
            unreachable!()
        };
        let id = id(other);
        run(other, "WATCH fields:a fields:b", OK);
        let expected = [("flags", "N"), ("watch", "2"), ("cmd", "watch")];
        check_fields(&line_of(asker, id), &expected);
        run(other, "MULTI", OK);
        let expected = [
            ("flags", "x"),
            ("multi", "0"),
            ("watch", "2"),
            ("cmd", "multi"),
        ];
        check_fields(&line_of(asker, id), &expected);
        run(other, "GET fields:a", QUEUED);
        run(other, "STRLEN fields:a", QUEUED);
        let expected = [
            ("flags", "x"),
            ("multi", "2"),
            ("watch", "2"),
            ("cmd", "strlen"),
        ];
        check_fields(&line_of(asker, id), &expected);
        run(other, "EXEC", b"*2\r\n$-1\r\n:0\r\n");
        let expected = [("flags", "N"), ("watch", "0"), ("cmd", "exec")];
        check_fields(&line_of(asker, id), &expected);
    });
}

#[test]
fn multi_is_0_after_watch_and_after_exec() {
    on_connection(|connection| {
        let expect = |connection: &mut Connection, value: &str| {
            let line = read_text(connection, "CLIENT INFO");
            check_fields(&line, &[("multi", value), ("flags", "N")]);
        };
        expect(connection, "-1");
        run(connection, "WATCH fields:a", OK);
        expect(connection, "0");
        run(connection, "UNWATCH", OK);
        expect(connection, "0");
    });
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        run(connection, "EXEC", b"*0\r\n");
        let line = read_text(connection, "CLIENT INFO");
        check_fields(&line, &[("multi", "0"), ("flags", "N")]);
    });
}

#[test]
fn client_info_inside_a_transaction() {
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        run(connection, "CLIENT INFO", QUEUED);
        connection.send(&request(&[b"EXEC"]));
        connection.expect_reply(b"*1\r\n$");
        let mut start = Vec::new();
        while !start.ends_with(b"\r\n") {
            start.extend(connection.receive_exactly(1));
        }
        let length = String::from_utf8(start)
            .unwrap()
            .trim_end()
            .parse()
            .unwrap();
        let line = String::from_utf8(connection.receive_exactly(length)).unwrap();
        connection.expect_reply(b"\r\n");
        check_fields(&line, &[("flags", "x"), ("multi", "1"), ("cmd", "exec")]);
    });
}

#[test]
fn a_blocked_client() {
    on_connections(2, |connections| {
        let [asker, other] = connections else {
            unreachable!()
        };
        let id = id(other);
        other.send(&request(&[b"BLPOP", b"fields:list", b"0"]));
        wait_for(asker, id, &[("flags", "b"), ("cmd", "blpop")]);
        run(asker, "RPUSH fields:list one", b":1\r\n");
        other.expect_reply(&[b"*2\r\n".to_vec(), bulk(b"fields:list"), bulk(b"one")].concat());
        check_fields(&line_of(asker, id), &[("flags", "N"), ("cmd", "blpop")]);
    });
}

#[test]
fn a_subscribed_client() {
    on_connections(2, |connections| {
        let [asker, other] = connections else {
            unreachable!()
        };
        let id = id(other);
        run(
            other,
            "SUBSCRIBE fields:one",
            &subscribed("subscribe", "fields:one", 1),
        );
        run(
            other,
            "SUBSCRIBE fields:two",
            &subscribed("subscribe", "fields:two", 2),
        );
        run(
            other,
            "PSUBSCRIBE fields:p*",
            &subscribed("psubscribe", "fields:p*", 3),
        );
        let expected = [
            ("flags", "P"),
            ("sub", "2"),
            ("psub", "1"),
            ("ssub", "0"),
            ("cmd", "psubscribe"),
        ];
        check_fields(&line_of(asker, id), &expected);
        run(
            other,
            "SSUBSCRIBE fields:s",
            &subscribed("ssubscribe", "fields:s", 1),
        );
        let expected = [("flags", "P"), ("sub", "2"), ("psub", "1"), ("ssub", "1")];
        check_fields(&line_of(asker, id), &expected);
        run(
            other,
            "UNSUBSCRIBE fields:one",
            &subscribed("unsubscribe", "fields:one", 2),
        );
        check_fields(&line_of(asker, id), &[("flags", "P"), ("sub", "1")]);
        run(
            other,
            "UNSUBSCRIBE fields:two",
            &subscribed("unsubscribe", "fields:two", 1),
        );
        run(
            other,
            "PUNSUBSCRIBE fields:p*",
            &subscribed("punsubscribe", "fields:p*", 0),
        );
        run(
            other,
            "SUNSUBSCRIBE fields:s",
            &subscribed("sunsubscribe", "fields:s", 0),
        );
        let expected = [("flags", "N"), ("sub", "0"), ("psub", "0"), ("ssub", "0")];
        check_fields(&line_of(asker, id), &expected);
    });
}

#[test]
fn a_subscribed_client_with_resp3() {
    on_connections(1, |connections| {
        let connection = &mut connections[0];
        hello_3(connection);
        let reply = b">3\r\n$9\r\nsubscribe\r\n$10\r\nfields:one\r\n:1\r\n";
        run(connection, "SUBSCRIBE fields:one", reply);
        let line = read_text(connection, "CLIENT INFO");
        check_fields(
            &line,
            &[
                ("flags", "P"),
                ("sub", "1"),
                ("resp", "3"),
                ("cmd", "client|info"),
            ],
        );
    });
}

#[test]
fn a_client_that_monitors() {
    let server = start_server();
    let mut asker = server.connect("asker: ");
    let mut other = server.connect("other: ");
    let id = id(&mut other);
    run(&mut other, "MONITOR", OK);
    check_fields(
        &line_of(&mut asker, id),
        &[("flags", "O"), ("cmd", "monitor")],
    );
}

#[test]
fn cmd_is_the_last_command() {
    on_connections(2, |connections| {
        let [asker, other] = connections else {
            unreachable!()
        };
        let id = id(other);
        run(other, "get fields:missing", support::MISSING);
        check_fields(&line_of(asker, id), &[("cmd", "get")]);
        run(other, "client setname x", OK);
        check_fields(&line_of(asker, id), &[("cmd", "client|setname")]);
        run(
            other,
            "NOPE",
            b"-ERR unknown command 'NOPE', with args beginning with: \r\n",
        );
        check_fields(&line_of(asker, id), &[("cmd", "NULL")]);
        check_fields(&line_of(other, id), &[("cmd", "client|list")]);
    });
}
