use support::{
    Connection, MISSING, OK, bulk, exchange, on_connection, on_connections, request, run,
};

const RESP3_MISSING: &[u8] = b"_\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const BAD_VALUES: [&[u8]; 6] = [
    b" ",
    b"my app",
    b"a\nb",
    b"a\tb",
    b"a\x7f",
    "\u{e9}".as_bytes(),
];

fn whole_reply(connection: &mut Connection, line: &str) -> String {
    let end = "$9\r\nthe-reply\r\n";
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    connection.send(&request(&[b"PING", b"the-reply"]));
    let mut reply = Vec::new();
    while !reply.ends_with(end.as_bytes()) {
        reply.extend(connection.receive_exactly(1));
    }
    let reply = String::from_utf8(reply).unwrap();
    reply.strip_suffix(end).unwrap().into()
}

fn hello_3(connection: &mut Connection) -> String {
    let reply = whole_reply(connection, "HELLO 3");
    assert!(reply.starts_with('%'), "HELLO 3 was answered {reply:?}");
    reply
}

fn id(connection: &mut Connection) -> u64 {
    let reply = whole_reply(connection, "CLIENT ID");
    let number = reply
        .strip_prefix(':')
        .and_then(|rest| rest.strip_suffix("\r\n"));
    match number.map(str::parse) {
        Some(Ok(id)) => id,
        _ => panic!("CLIENT ID was answered {reply:?}"),
    }
}

fn text(reply: &str, start: &str) -> String {
    let (length, rest) = reply
        .strip_prefix(&start[..1])
        .and_then(|rest| rest.split_once("\r\n"))
        .unwrap_or_else(|| panic!("the reply is {reply:?}"));
    assert_eq!(length.parse(), Ok(rest.len() - 2), "the reply is {reply:?}");
    let text = rest
        .strip_prefix(&start[1..])
        .and_then(|rest| rest.strip_suffix("\n\r\n"));
    text.unwrap_or_else(|| panic!("the reply is {reply:?}"))
        .into()
}

fn field<'a>(line: &'a str, name: &str) -> &'a str {
    let mut fields = line.split(' ').filter_map(|field| field.split_once('='));
    match fields.find(|(found, _)| *found == name) {
        Some((_, value)) => value,
        None => panic!("no {name}= in {line:?}"),
    }
}

fn check_line(line: &str, id: u64, name: &str, version: &str) {
    assert_eq!(field(line, "id"), id.to_string(), "in {line:?}");
    assert_eq!(field(line, "name"), name, "in {line:?}");
    assert_eq!(field(line, "db"), "0", "in {line:?}");
    assert_eq!(field(line, "resp"), version, "in {line:?}");
}

fn line_of(list: &str, id: u64) -> &str {
    let id = id.to_string();
    let mut lines = list.split('\n').filter(|line| field(line, "id") == id);
    let line = lines.next();
    assert!(lines.next().is_none(), "two lines with id={id} in {list:?}");
    line.unwrap_or_else(|| panic!("no line with id={id} in {list:?}"))
}

fn check_both(steps: &[(&str, &[u8])]) {
    on_connection(|connection| {
        for (line, reply) in steps {
            run(connection, line, reply);
        }
        hello_3(connection);
        for (line, reply) in steps {
            run(connection, line, reply);
        }
    });
}

#[test]
fn client_getname() {
    on_connection(|connection| {
        run(connection, "CLIENT GETNAME", MISSING);
        run(connection, "CLIENT SETNAME app", OK);
        run(connection, "CLIENT GETNAME", &bulk(b"app"));
        run(connection, "client getname", &bulk(b"app"));
        exchange(
            connection,
            &request(&[b"CLIENT", b"SETNAME", b"my app"]),
            b"-ERR Client names cannot contain spaces, newlines or special characters.\r\n",
        );
        run(connection, "CLIENT GETNAME", &bulk(b"app"));
        run(connection, "CLIENT SETNAME ", OK);
        run(connection, "CLIENT GETNAME", MISSING);
    });
}

#[test]
fn client_getname_after_hello() {
    on_connection(|connection| {
        hello_3(connection);
        run(connection, "CLIENT GETNAME", RESP3_MISSING);
        whole_reply(connection, "HELLO 3 SETNAME app");
        run(connection, "CLIENT GETNAME", &bulk(b"app"));
        whole_reply(connection, "HELLO 2");
        run(connection, "CLIENT GETNAME", &bulk(b"app"));
        run(
            connection,
            "HELLO 3 SETNAME other text",
            b"-ERR Syntax error in HELLO option 'text'\r\n",
        );
        run(connection, "CLIENT GETNAME", &bulk(b"app"));
        whole_reply(connection, "HELLO 2 SETNAME ");
        run(connection, "CLIENT GETNAME", MISSING);
    });
}

#[test]
fn each_connection_has_its_own_name() {
    on_connections(3, |connections| {
        let [first, second, third] = connections else {
            unreachable!()
        };
        run(first, "CLIENT SETNAME one", OK);
        run(second, "CLIENT SETNAME two", OK);
        run(first, "CLIENT GETNAME", &bulk(b"one"));
        run(second, "CLIENT GETNAME", &bulk(b"two"));
        run(third, "CLIENT GETNAME", MISSING);
    });
}

#[test]
fn client_id_stays_the_same() {
    on_connection(|connection| {
        let first = id(connection);
        assert!(first > 0);
        assert_eq!(
            whole_reply(connection, "client id"),
            format!(":{first}\r\n")
        );
        let hello = hello_3(connection);
        assert!(
            hello.contains(&format!("$2\r\nid\r\n:{first}\r\n")),
            "the id is {first}, HELLO was answered {hello:?}"
        );
        assert_eq!(id(connection), first);
        run(connection, "RESET", b"+RESET\r\n");
        assert_eq!(id(connection), first);
    });
}

#[test]
fn client_ids_grow() {
    let mut last = 0;
    for _ in 0..3 {
        on_connections(1, |connections| {
            let next = id(&mut connections[0]);
            assert!(next > last, "{next} came after {last}");
            last = next;
        });
    }
}

#[test]
fn client_info() {
    on_connection(|connection| {
        let id = id(connection);
        let line = text(&whole_reply(connection, "CLIENT INFO"), "$");
        check_line(&line, id, "", "2");
        run(connection, "CLIENT SETNAME app", OK);
        let line = text(&whole_reply(connection, "client info"), "$");
        check_line(&line, id, "app", "2");
        assert!(!line.contains('\n'), "more than one line: {line:?}");
    });
}

#[test]
fn client_info_after_hello_3() {
    on_connection(|connection| {
        let id = id(connection);
        whole_reply(connection, "HELLO 3 SETNAME app");
        let line = text(&whole_reply(connection, "CLIENT INFO"), "=txt:");
        check_line(&line, id, "app", "3");
        run(connection, "RESET", b"+RESET\r\n");
        let line = text(&whole_reply(connection, "CLIENT INFO"), "$");
        check_line(&line, id, "", "2");
    });
}

#[test]
fn client_list() {
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        let ids = [id(first), id(second)];
        run(first, "CLIENT SETNAME listed", OK);
        hello_3(second);
        for line in ["CLIENT LIST", "client list"] {
            let list = text(&whole_reply(first, line), "$");
            check_line(line_of(&list, ids[0]), ids[0], "listed", "2");
            check_line(line_of(&list, ids[1]), ids[1], "", "3");
        }
        let list = text(&whole_reply(second, "CLIENT LIST"), "=txt:");
        check_line(line_of(&list, ids[0]), ids[0], "listed", "2");
        check_line(line_of(&list, ids[1]), ids[1], "", "3");
    });
}

#[test]
fn client_setinfo() {
    check_both(&[
        ("CLIENT SETINFO LIB-NAME app", OK),
        ("CLIENT SETINFO LIB-VER 1.2.3", OK),
        ("client setinfo lib-name other(app_v1)", OK),
        ("client setinfo Lib-Ver 2", OK),
        ("CLIENT SETINFO LIB-NAME ", OK),
        ("CLIENT SETINFO LIB-VER ", OK),
    ]);
}

#[test]
fn client_setinfo_with_a_refused_value() {
    on_connection(|connection| {
        for option in ["LIB-NAME", "LIB-VER", "lib-name", "Lib-Ver"] {
            let error =
                format!("-ERR {option} cannot contain spaces, newlines or special characters.\r\n");
            for value in BAD_VALUES {
                let command = request(&[b"CLIENT", b"SETINFO", option.as_bytes(), value]);
                exchange(connection, &command, error.as_bytes());
            }
        }
    });
}

#[test]
fn client_setinfo_with_an_unknown_option() {
    on_connection(|connection| {
        for option in ["NOPE", "nope", "LIB-NAMES", ""] {
            let error = format!("-ERR Unrecognized option '{option}'\r\n");
            for value in [b"app".as_slice(), b"my app"] {
                let command = request(&[b"CLIENT", b"SETINFO", option.as_bytes(), value]);
                exchange(connection, &command, error.as_bytes());
            }
        }
    });
}

#[test]
fn client_no_evict_and_no_touch() {
    for name in ["NO-EVICT", "NO-TOUCH", "no-evict", "no-touch"] {
        let line = |value: &str| format!("CLIENT {name} {value}");
        check_both(&[
            (&line("ON"), OK),
            (&line("on"), OK),
            (&line("OFF"), OK),
            (&line("Off"), OK),
            (&line("maybe"), SYNTAX),
            (&line("1"), SYNTAX),
            (&line(""), SYNTAX),
        ]);
    }
}

#[test]
fn a_wrong_number_of_arguments() {
    for (line, name) in [
        ("CLIENT GETNAME text", "getname"),
        ("client getname text", "getname"),
        ("CLIENT ID 1", "id"),
        ("CLIENT INFO text", "info"),
        ("CLIENT SETINFO", "setinfo"),
        ("CLIENT SETINFO LIB-NAME", "setinfo"),
        ("CLIENT SETINFO NOPE", "setinfo"),
        ("CLIENT SETINFO LIB-NAME my app", "setinfo"),
        ("CLIENT NO-EVICT", "no-evict"),
        ("CLIENT NO-EVICT maybe on", "no-evict"),
        ("CLIENT NO-TOUCH", "no-touch"),
        ("CLIENT NO-TOUCH on on", "no-touch"),
    ] {
        let error = format!("-ERR wrong number of arguments for 'client|{name}' command\r\n");
        on_connections(1, |connections| {
            let connection = &mut connections[0];
            run(connection, line, error.as_bytes());
            run(connection, "MULTI", OK);
            run(connection, line, error.as_bytes());
            run(connection, "EXEC", ABORTED);
        });
    }
}

#[test]
fn names_and_settings_inside_a_transaction() {
    let steps: [(&str, &[u8]); 9] = [
        ("CLIENT GETNAME", MISSING),
        ("CLIENT SETNAME app", OK),
        ("CLIENT GETNAME", b"$3\r\napp\r\n"),
        ("CLIENT SETINFO LIB-NAME app", OK),
        (
            "CLIENT SETINFO NOPE app",
            b"-ERR Unrecognized option 'NOPE'\r\n",
        ),
        ("CLIENT NO-EVICT on", OK),
        ("CLIENT NO-EVICT maybe", SYNTAX),
        ("CLIENT NO-TOUCH off", OK),
        ("CLIENT NO-TOUCH maybe", SYNTAX),
    ];
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        for (line, _) in steps {
            run(connection, line, QUEUED);
        }
        let replies = steps.map(|(_, reply)| reply).concat();
        run(connection, "EXEC", &[b"*9\r\n", &replies[..]].concat());
    });
}

#[test]
fn client_id_and_info_inside_a_transaction() {
    on_connection(|connection| {
        let id = id(connection);
        for (version, start) in [("2", "$"), ("3", "=txt:")] {
            whole_reply(connection, &format!("HELLO {version} SETNAME app"));
            for line in ["CLIENT INFO", "CLIENT LIST"] {
                run(connection, "MULTI", OK);
                run(connection, "CLIENT ID", QUEUED);
                run(connection, line, QUEUED);
                let reply = whole_reply(connection, "EXEC");
                let info = reply.strip_prefix(&format!("*2\r\n:{id}\r\n"));
                let info = info.unwrap_or_else(|| panic!("EXEC was answered {reply:?}"));
                check_line(line_of(&text(info, start), id), id, "app", version);
            }
        }
    });
}
