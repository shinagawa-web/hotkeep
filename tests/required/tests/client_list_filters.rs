use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, on_connection, on_connections, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(10);
const SYNTAX: &str = "syntax error";
const NONE: [u64; 0] = [];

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

fn listed(asker: &mut Connection, filters: &str) -> Vec<u64> {
    let list = read_text(asker, &format!("CLIENT LIST {filters}"));
    let ids = list.lines();
    let ids = ids.map(|line| field(line, "id").parse().unwrap());
    sorted(ids.collect::<Vec<_>>())
}

fn sorted(ids: impl Into<Vec<u64>>) -> Vec<u64> {
    let mut ids = ids.into();
    ids.sort();
    ids
}

fn wait_for_a_second(asker: &mut Connection, id: u64, name: &str) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let line = read_text(asker, &format!("CLIENT LIST ID {id}"));
        if field(&line, name) != "0" {
            return;
        }
        assert!(Instant::now() < deadline, "{line}");
        sleep(Duration::from_millis(50));
    }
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

fn check_errors(cases: &[(&str, &str)]) {
    on_connection(|connection| {
        for (filters, error) in cases {
            let error = format!("-ERR {error}\r\n");
            run(
                connection,
                &format!("CLIENT LIST {filters}"),
                error.as_bytes(),
            );
        }
    });
}

#[test]
fn ids() {
    on_connections(3, |connections| {
        let [asker, second, third] = connections else {
            unreachable!()
        };
        let [a, b, c] = [id(asker), id(second), id(third)];
        for (filters, expected) in [
            (format!("ID {b}"), vec![b]),
            (format!("ID {a} {c}"), vec![a, c]),
            (format!("ID {c} {b} {a}"), vec![a, b, c]),
            (format!("id {b} {b}"), vec![b]),
            (format!("ID {b} 999999999"), vec![b]),
            (format!("ID {a} ID {c}"), vec![a, c]),
        ] {
            assert_eq!(listed(asker, &filters), sorted(expected), "{filters}");
        }
    });
}

#[test]
fn an_id_that_no_client_has() {
    on_connection(|connection| {
        run(connection, "CLIENT LIST ID 999999999", b"$0\r\n\r\n");
        hello_3(connection);
        run(connection, "CLIENT LIST ID 999999999", b"=4\r\ntxt:\r\n");
    });
}

#[test]
fn errors_of_ids() {
    let small = "client-id should be greater than 0";
    check_errors(&[
        ("ID", SYNTAX),
        ("ID x", SYNTAX),
        ("ID 1 x", SYNTAX),
        ("ID 9223372036854775808", SYNTAX),
        ("ID 0", small),
        ("ID -1", small),
        ("ID 1 0", small),
        ("NOT-ID x", SYNTAX),
        ("NOT-ID 0", small),
    ]);
}

#[test]
fn types() {
    let server = start_server();
    let mut asker = server.connect("asker: ");
    let mut subscriber = server.connect("subscriber: ");
    let mut monitor = server.connect("monitor: ");
    let [a, s, m] = [&mut asker, &mut subscriber, &mut monitor].map(id);
    run(
        &mut subscriber,
        "PSUBSCRIBE c*",
        &subscribed("psubscribe", "c*", 1),
    );
    run(&mut monitor, "MONITOR", OK);
    for (filters, expected) in [
        ("TYPE normal", vec![a, m]),
        ("type NORMAL", vec![a, m]),
        ("TYPE pubsub", vec![s]),
        ("TYPE PubSub", vec![s]),
        ("TYPE master", vec![]),
        ("TYPE primary", vec![]),
        ("TYPE slave", vec![]),
        ("TYPE replica", vec![]),
        ("TYPE normal TYPE pubsub", vec![s]),
        ("NOT-TYPE normal", vec![s]),
        ("NOT-TYPE pubsub", vec![a, m]),
    ] {
        assert_eq!(listed(&mut asker, filters), sorted(expected), "{filters}");
    }
}

#[test]
fn a_type_that_does_not_exist() {
    check_errors(&[
        ("TYPE nope", "Unknown client type 'nope'"),
        ("TYPE Nope", "Unknown client type 'Nope'"),
        ("NOT-TYPE nope", "Unknown client type 'nope'"),
        ("TYPE", SYNTAX),
        ("TYPE normal pubsub", SYNTAX),
    ]);
}

#[test]
fn addresses() {
    let server = start_server();
    let mut asker = server.connect("asker: ");
    let mut other = server.connect("other: ");
    let [a, b] = [&mut asker, &mut other].map(id);
    let line = read_text(&mut other, "CLIENT INFO");
    let address = field(&line, "addr");
    let own = format!("127.0.0.1:{}", server.port());
    for (filters, expected) in [
        (format!("ADDR {address}"), vec![b]),
        (format!("NOT-ADDR {address}"), vec![a]),
        ("ADDR nope".into(), vec![]),
        (format!("ADDR {own}"), vec![]),
        (format!("LADDR {own}"), vec![a, b]),
        (format!("LADDR {address}"), vec![]),
        (format!("NOT-LADDR {own}"), vec![]),
        ("IP 127.0.0.1".into(), vec![a, b]),
        ("IP 127.0.0.2".into(), vec![]),
        ("NOT-IP 127.0.0.1".into(), vec![]),
    ] {
        assert_eq!(listed(&mut asker, &filters), sorted(expected), "{filters}");
    }
}

#[test]
fn users() {
    on_connections(2, |connections| {
        let [asker, other] = connections else {
            unreachable!()
        };
        let [a, b] = [id(asker), id(other)];
        let ids = format!("ID {a} {b}");
        let both = listed(asker, &format!("{ids} USER default"));
        assert_eq!(both, sorted([a, b]));
        assert_eq!(listed(asker, &format!("{ids} NOT-USER default")), NONE);
        for name in ["USER", "NOT-USER"] {
            let line = format!("CLIENT LIST {name} nobody");
            run(asker, &line, b"-ERR No such user 'nobody'\r\n");
        }
    });
}

#[test]
fn skipme() {
    on_connections(2, |connections| {
        let [asker, other] = connections else {
            unreachable!()
        };
        let [a, b] = [id(asker), id(other)];
        for (option, expected) in [
            ("SKIPME yes", vec![b]),
            ("skipme YES", vec![b]),
            ("SKIPME no", vec![a, b]),
        ] {
            let filters = format!("ID {a} {b} {option}");
            assert_eq!(listed(asker, &filters), sorted(expected), "{filters}");
        }
    });
    check_errors(&[("SKIPME maybe", SYNTAX), ("SKIPME", SYNTAX)]);
}

#[test]
fn age_and_idle_time() {
    on_connections(2, |connections| {
        let [asker, quiet] = connections else {
            unreachable!()
        };
        let [a, b] = [id(asker), id(quiet)];
        wait_for_a_second(asker, b, "idle");
        for (filters, expected) in [
            (format!("ID {b} MAXAGE 1"), vec![b]),
            (format!("ID {a} {b} MAXAGE 100000"), vec![]),
            (format!("ID {a} {b} IDLE 1"), vec![b]),
            (format!("ID {a} {b} IDLE 100000"), vec![]),
        ] {
            assert_eq!(listed(asker, &filters), sorted(expected), "{filters}");
        }
    });
}

#[test]
fn errors_of_numbers() {
    let outside = "DB number should be between 0 and 15";
    check_errors(&[
        ("MAXAGE x", "maxage is not an integer or out of range"),
        ("MAXAGE 0", "maxage should be greater than 0"),
        ("MAXAGE -1", "maxage should be greater than 0"),
        ("IDLE x", "idle is not an integer or out of range"),
        ("IDLE 0", "idle should be greater than 0"),
        ("IDLE -1", "idle should be greater than 0"),
        ("DB x", "DB is not an integer or out of range"),
        ("DB 16", outside),
        ("DB -1", outside),
        ("NOT-DB x", "NOT-DB is not an integer or out of range"),
    ]);
}

#[test]
fn names_libraries_and_databases() {
    on_connections(2, |connections| {
        let [asker, other] = connections else {
            unreachable!()
        };
        let [a, b] = [id(asker), id(other)];
        run(other, "CLIENT SETNAME app", OK);
        run(other, "CLIENT SETINFO LIB-NAME lib", OK);
        run(other, "CLIENT SETINFO LIB-VER 1.2", OK);
        run(other, "SELECT 3", OK);
        for (name, value, wrong) in [
            ("NAME", "app", "ap"),
            ("LIB-NAME", "lib", "LIB"),
            ("LIB-VER", "1.2", "1"),
            ("DB", "3", "4"),
        ] {
            for (filter, expected) in [
                (format!("{name} {value}"), vec![b]),
                (format!("{name} {wrong}"), vec![]),
                (format!("NOT-{name} {value}"), vec![a]),
                (format!("NOT-{name} {wrong}"), vec![a, b]),
            ] {
                let filters = format!("ID {a} {b} {filter}");
                assert_eq!(listed(asker, &filters), sorted(expected), "{filters}");
            }
        }
    });
}

#[test]
fn flags() {
    on_connections(3, |connections| {
        let [asker, queues, subscriber] = connections else {
            unreachable!()
        };
        let [a, q, s] = [id(asker), id(queues), id(subscriber)];
        run(queues, "MULTI", OK);
        let reply = subscribed("subscribe", "filters:c", 1);
        run(subscriber, "SUBSCRIBE filters:c", &reply);
        for (filter, expected) in [
            ("FLAGS N", vec![a]),
            ("FLAGS x", vec![q]),
            ("FLAGS P", vec![s]),
            ("FLAGS b", vec![]),
            ("FLAGS xP", vec![]),
            ("NOT-FLAGS x", vec![a, s]),
        ] {
            let filters = format!("ID {a} {q} {s} {filter}");
            assert_eq!(listed(asker, &filters), sorted(expected), "{filters}");
        }
    });
    check_errors(&[
        ("FLAGS ?", "Unknown flags found in the provided filter: ?"),
        ("FLAGS N?", "Unknown flags found in the provided filter: N?"),
        (
            "NOT-FLAGS ?",
            "Unknown flags found in the NOT-FLAGS filter: ?",
        ),
    ]);
}

#[test]
fn not_ids() {
    let server = start_server();
    let mut connections = [(); 3].map(|()| server.connect(""));
    let [a, b, c] = connections.each_mut().map(id);
    let asker = &mut connections[0];
    let others = listed(asker, &format!("NOT-ID {b}"));
    assert_eq!(others, sorted([a, c]));
    assert_eq!(listed(asker, &format!("NOT-ID {a} {c}")), [b]);
    assert_eq!(listed(asker, &format!("ID {a} {b} NOT-ID {a}")), [b]);
}

#[test]
fn several_filters_together() {
    on_connections(3, |connections| {
        let [asker, second, third] = connections else {
            unreachable!()
        };
        let [a, b, c] = [id(asker), id(second), id(third)];
        run(second, "CLIENT SETNAME same", OK);
        run(third, "CLIENT SETNAME same", OK);
        run(third, "SELECT 2", OK);
        for (filters, expected) in [
            (format!("ID {a} {b} {c} TYPE normal NAME same"), vec![b, c]),
            (format!("NAME same ID {a} {b} {c} DB 2"), vec![c]),
            (format!("TYPE pubsub ID {a} {b} {c}"), vec![]),
            (format!("SKIPME yes USER default ID {a} {b}"), vec![b]),
        ] {
            assert_eq!(listed(asker, &filters), sorted(expected), "{filters}");
        }
    });
}

#[test]
fn errors_of_the_syntax() {
    check_errors(&[
        ("NOPE", SYNTAX),
        ("NOPE 1", SYNTAX),
        ("ID 1 NOPE 1", SYNTAX),
        ("ID 1 TYPE", SYNTAX),
        ("USER", SYNTAX),
        ("ADDR", SYNTAX),
        ("LADDR", SYNTAX),
        ("NAME", SYNTAX),
        ("NAME app IDLE", SYNTAX),
        ("NOT-MAXAGE 1", SYNTAX),
        ("NOT-IDLE 1", SYNTAX),
        ("TYPE nope NOPE 1", "Unknown client type 'nope'"),
    ]);
}
