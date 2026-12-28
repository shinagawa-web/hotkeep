use support::{Connection, MISSING, OK, check, exchange, get, on_connection, request, run};

const RESP3_MISSING: &[u8] = b"_\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const BAD_NAME: &[u8] =
    b"-ERR Client names cannot contain spaces, newlines or special characters.\r\n";
const SETNAME_COUNT: &[u8] = b"-ERR wrong number of arguments for 'client|setname' command\r\n";
const CLIENT_COUNT: &[u8] = b"-ERR wrong number of arguments for 'client' command\r\n";
const UNKNOWN: &[u8] = b"-ERR unknown subcommand 'NOPE'. Try CLIENT HELP.\r\n";
const UNKNOWN_OPTION: &[u8] = b"-ERR Syntax error in HELLO option 'text'\r\n";
const UNSUPPORTED: &[u8] = b"-NOPROTO unsupported protocol version\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR Protocol version is not an integer or out of range\r\n";
const BAD_NAMES: [&[u8]; 8] = [
    b" ",
    b"my app",
    b"app ",
    b"a\nb",
    b"a\r\nb",
    b"a\tb",
    b"a\x7f",
    "\u{e9}".as_bytes(),
];

fn whole_reply(connection: &mut Connection, command: &[&[u8]]) -> Vec<u8> {
    let end = b"$9\r\nthe-reply\r\n";
    connection.send(&request(command));
    connection.send(&request(&[b"PING", b"the-reply"]));
    let mut reply = Vec::new();
    while !reply.ends_with(end) {
        reply.extend(connection.receive_exactly(1));
    }
    reply.truncate(reply.len() - end.len());
    reply
}

fn hello(connection: &mut Connection, command: &[&[u8]]) {
    let (start, missing) = match command[1] {
        b"3" => (b"%", RESP3_MISSING),
        _ => (b"*", MISSING),
    };
    let proto = [b"$5\r\nproto\r\n:", command[1], b"\r\n"].concat();
    let reply = whole_reply(connection, command);
    assert!(
        reply.starts_with(start) && reply.windows(proto.len()).any(|part| part == proto),
        "HELLO was answered \"{}\"",
        reply.escape_ascii()
    );
    get(connection, b"names-never-set", missing);
}

fn check_refused(command: &[&[u8]], error: &[u8]) {
    on_connection(|connection| {
        exchange(connection, &request(command), error);
        get(connection, b"names-never-set", MISSING);
        hello(connection, &[b"HELLO", b"3"]);
        exchange(connection, &request(command), error);
        get(connection, b"names-never-set", RESP3_MISSING);
    });
}

#[test]
fn hello_with_a_name() {
    on_connection(|connection| {
        hello(connection, &[b"HELLO", b"2", b"SETNAME", b"app"]);
        hello(connection, &[b"HELLO", b"3", b"SETNAME", b"app"]);
        hello(connection, &[b"HELLO", b"3", b"SETNAME", b"other"]);
        hello(connection, &[b"HELLO", b"2", b"SETNAME", b""]);
    });
}

#[test]
fn hello_with_a_name_in_small_letters() {
    on_connection(|connection| {
        hello(connection, &[b"hello", b"3", b"setname", b"app"]);
        hello(connection, &[b"hello", b"2", b"SetName", b"app"]);
    });
}

#[test]
fn hello_with_two_names() {
    on_connection(|connection| {
        let two: [&[u8]; 6] = [b"HELLO", b"3", b"SETNAME", b"a", b"SETNAME", b"b"];
        hello(connection, &two);
    });
    for names in [["my app", "app"], ["app", "my app"]] {
        let [first, second] = names.map(str::as_bytes);
        check_refused(
            &[b"HELLO", b"2", b"SETNAME", first, b"SETNAME", second],
            BAD_NAME,
        );
    }
}

#[test]
fn hello_without_the_name() {
    for option in ["SETNAME", "setname"] {
        let error = format!("-ERR Syntax error in HELLO option '{option}'\r\n");
        let option = option.as_bytes();
        for version in [b"2", b"3"] {
            check_refused(&[b"HELLO", version, option], error.as_bytes());
        }
        check_refused(
            &[b"HELLO", b"2", b"SETNAME", b"app", option],
            error.as_bytes(),
        );
    }
}

#[test]
fn hello_with_a_refused_name() {
    on_connection(|connection| {
        for (version, other, missing) in [(b"2", b"3", MISSING), (b"3", b"2", RESP3_MISSING)] {
            hello(connection, &[b"HELLO", version]);
            for name in BAD_NAMES {
                let refused = request(&[b"HELLO", other, b"SETNAME", name]);
                exchange(connection, &refused, BAD_NAME);
                get(connection, b"names-never-set", missing);
            }
        }
    });
}

#[test]
fn hello_with_a_name_and_an_unknown_option() {
    for version in [b"2", b"3"] {
        check_refused(
            &[b"HELLO", version, b"SETNAME", b"app", b"text"],
            UNKNOWN_OPTION,
        );
        check_refused(
            &[b"HELLO", version, b"text", b"SETNAME", b"app"],
            UNKNOWN_OPTION,
        );
    }
}

#[test]
fn the_first_wrong_option_is_reported() {
    check_refused(&[b"HELLO", b"3", b"SETNAME", b"my app", b"text"], BAD_NAME);
    check_refused(
        &[b"HELLO", b"3", b"text", b"SETNAME", b"my app"],
        UNKNOWN_OPTION,
    );
}

#[test]
fn hello_checks_the_version_before_the_name() {
    check_refused(&[b"HELLO", b"4", b"SETNAME", b"app"], UNSUPPORTED);
    check_refused(&[b"HELLO", b"4", b"SETNAME", b"my app"], UNSUPPORTED);
    check_refused(&[b"HELLO", b"4", b"SETNAME"], UNSUPPORTED);
    check_refused(&[b"HELLO", b"SETNAME", b"app"], NOT_A_NUMBER);
}

#[test]
fn hello_with_a_name_inside_a_transaction() {
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        run(connection, "HELLO 3 SETNAME app", QUEUED);
        run(connection, "GET names-never-set", QUEUED);
        let reply = whole_reply(connection, &[b"EXEC"]);
        let proto = b"$5\r\nproto\r\n:3\r\n";
        assert!(
            reply.starts_with(b"*2\r\n%")
                && reply.windows(proto.len()).any(|part| part == proto)
                && reply.ends_with(RESP3_MISSING),
            "EXEC was answered \"{}\"",
            reply.escape_ascii()
        );
        run(connection, "MULTI", OK);
        let refused = request(&[b"HELLO", b"2", b"SETNAME", b"my app"]);
        exchange(connection, &refused, QUEUED);
        run(connection, "EXEC", &[b"*1\r\n", BAD_NAME].concat());
        get(connection, b"names-never-set", RESP3_MISSING);
    });
}

#[test]
fn client_setname() {
    let long = "a".repeat(300);
    on_connection(|connection| {
        for name in ["app", "app", "other-app:1", "\"'\\", &long, ""] {
            let set = request(&[b"CLIENT", b"SETNAME", name.as_bytes()]);
            exchange(connection, &set, OK);
        }
        run(connection, "client setname app", OK);
        hello(connection, &[b"HELLO", b"3"]);
        run(connection, "CLIENT SETNAME app", OK);
    });
}

#[test]
fn client_setname_with_a_refused_name() {
    on_connection(|connection| {
        for name in BAD_NAMES {
            let set = request(&[b"CLIENT", b"SETNAME", name]);
            exchange(connection, &set, BAD_NAME);
        }
        run(connection, "CLIENT SETNAME app", OK);
    });
}

#[test]
fn every_byte_in_a_name() {
    on_connection(|connection| {
        for byte in 1..=255 {
            let set = request(&[b"CLIENT", b"SETNAME", &[b'a', byte]]);
            let allowed = (b'!'..=b'~').contains(&byte);
            exchange(connection, &set, if allowed { OK } else { BAD_NAME });
        }
    });
}

#[test]
fn client_with_a_wrong_number_of_arguments() {
    check(&[
        ("CLIENT", CLIENT_COUNT),
        ("client", CLIENT_COUNT),
        ("CLIENT SETNAME", SETNAME_COUNT),
        ("client setname", SETNAME_COUNT),
        ("CLIENT SETNAME my app", SETNAME_COUNT),
    ]);
}

#[test]
fn client_with_an_unknown_subcommand() {
    check(&[
        ("CLIENT NOPE", UNKNOWN),
        ("client NOPE a b", UNKNOWN),
        (
            "CLIENT nope",
            b"-ERR unknown subcommand 'nope'. Try CLIENT HELP.\r\n",
        ),
        (
            "CLIENT SETNAMES app",
            b"-ERR unknown subcommand 'SETNAMES'. Try CLIENT HELP.\r\n",
        ),
        (
            "CLIENT a\r\nb",
            b"-ERR unknown subcommand 'a  b'. Try CLIENT HELP.\r\n",
        ),
        (
            "CLIENT ",
            b"-ERR unknown subcommand ''. Try CLIENT HELP.\r\n",
        ),
    ]);
}

#[test]
fn client_setname_inside_a_transaction() {
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        run(connection, "CLIENT SETNAME app", QUEUED);
        let refused = request(&[b"CLIENT", b"SETNAME", b"my app"]);
        exchange(connection, &refused, QUEUED);
        run(connection, "GET names-never-set", QUEUED);
        let replies = [b"*3\r\n", OK, BAD_NAME, MISSING].concat();
        run(connection, "EXEC", &replies);
    });
}

#[test]
fn a_refused_client_command_ends_the_transaction() {
    for (line, error) in [
        ("CLIENT", CLIENT_COUNT),
        ("CLIENT SETNAME", SETNAME_COUNT),
        ("CLIENT NOPE", UNKNOWN),
    ] {
        check(&[
            ("MULTI", OK),
            ("SET names-aborted value", QUEUED),
            (line, error),
            ("EXEC", ABORTED),
            ("EXISTS names-aborted", b":0\r\n"),
        ]);
    }
}
