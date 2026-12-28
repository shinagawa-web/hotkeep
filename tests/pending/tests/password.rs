use support::{
    Connection, MISSING, OK, bulk, exchange, get, on_connection, on_connections, request,
    require_password, run, set, until_closed,
};

const PASSWORD: &str = "made up \"pass\" 'word' \\ $HOME #1\t\u{1}\r\n\u{e9}";
const RESP3_MISSING: &[u8] = b"_\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const NO_LOGIN: &[u8] = b"-NOAUTH Authentication required.\r\n";
const HELLO_NO_LOGIN: &[u8] =
    b"-NOAUTH HELLO must be called with the client already authenticated, \
    otherwise the HELLO <proto> AUTH <user> <pass> option can be used to authenticate the client \
    and select the RESP protocol version at the same time\r\n";
const EXEC_NO_LOGIN: &[u8] =
    b"-EXECABORT Transaction discarded because of: NOAUTH Authentication required.\r\n";
const WRONG: &[u8] = b"-WRONGPASS invalid username-password pair or user is disabled.\r\n";
const AUTH_COUNT: &[u8] = b"-ERR wrong number of arguments for 'auth' command\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const UNSUPPORTED: &[u8] = b"-NOPROTO unsupported protocol version\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR Protocol version is not an integer or out of range\r\n";
const UNKNOWN_OPTION: &[u8] = b"-ERR Syntax error in HELLO option 'text'\r\n";
const BAD_NAME: &[u8] =
    b"-ERR Client names cannot contain spaces, newlines or special characters.\r\n";

fn password() -> &'static [u8] {
    PASSWORD.as_bytes()
}

fn auth() -> Vec<u8> {
    request(&[b"AUTH", password()])
}

fn hello(connection: &mut Connection, command: &[&[u8]]) {
    let end = bulk(b"the-reply");
    connection.send(&[request(command), request(&[b"PING", b"the-reply"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
        assert!(!reply.starts_with(b"-"), "HELLO was answered with an error");
    }
    let start = if command[1] == b"3" { b"%" } else { b"*" };
    let proto = [b"$5\r\nproto\r\n:", command[1], b"\r\n"].concat();
    assert!(
        reply.starts_with(start) && reply.windows(proto.len()).any(|part| part == proto),
        "HELLO was answered \"{}\"",
        reply.escape_ascii()
    );
}

fn with_password(exchanges: impl FnOnce(&mut Connection)) {
    require_password(PASSWORD);
    on_connection(exchanges);
}

fn logged_in(exchanges: impl FnOnce(&mut Connection)) {
    with_password(|connection| {
        exchange(connection, &auth(), OK);
        exchanges(connection);
    });
}

#[test]
fn commands_before_the_login() {
    with_password(|connection| {
        for line in [
            "GET before",
            "SET before value",
            "PING",
            "PING text",
            "ECHO text",
            "INFO",
            "CLIENT SETNAME app",
            "SELECT 0",
            "SELECT 1000",
            "MULTI",
            "ping",
        ] {
            run(connection, line, NO_LOGIN);
        }
        exchange(connection, b"PING\r\n", NO_LOGIN);
        exchange(connection, &auth(), OK);
        get(connection, b"before", MISSING);
    });
}

#[test]
fn wrong_commands_before_the_login() {
    with_password(|connection| {
        for line in [
            "NOPE text",
            "GET",
            "PING a b",
            "MULTI text",
            "CLIENT",
            "CLIENT NOPE",
        ] {
            run(connection, line, NO_LOGIN);
        }
        run(connection, "AUTH", AUTH_COUNT);
        run(connection, "AUTH a b c", SYNTAX);
        run(connection, "GET before", NO_LOGIN);
    });
}

#[test]
fn quit_before_the_login() {
    require_password(PASSWORD);
    for line in ["QUIT", "quit", "QUIT text"] {
        until_closed(|connection| run(connection, line, OK));
    }
}

#[test]
fn a_transaction_before_the_login() {
    with_password(|connection| {
        run(connection, "EXEC", EXEC_NO_LOGIN);
        run(connection, "MULTI", NO_LOGIN);
        run(connection, "SET early value", NO_LOGIN);
        run(connection, "EXEC", EXEC_NO_LOGIN);
        exchange(connection, &auth(), OK);
        run(connection, "EXEC", b"-ERR EXEC without MULTI\r\n");
        get(connection, b"early", MISSING);
    });
}

#[test]
fn hello_before_the_login() {
    with_password(|connection| {
        for (line, error) in [
            ("HELLO", HELLO_NO_LOGIN),
            ("HELLO 2", HELLO_NO_LOGIN),
            ("HELLO 3", HELLO_NO_LOGIN),
            ("hello 3", HELLO_NO_LOGIN),
            ("HELLO 3 SETNAME app", HELLO_NO_LOGIN),
            ("HELLO 4", UNSUPPORTED),
            ("HELLO three", NOT_A_NUMBER),
            ("HELLO 3 text", UNKNOWN_OPTION),
        ] {
            run(connection, line, error);
            run(connection, "GET before", NO_LOGIN);
        }
        exchange(connection, &auth(), OK);
        get(connection, b"before", MISSING);
    });
}

#[test]
fn the_right_password() {
    for command in [
        request(&[b"AUTH", password()]),
        request(&[b"AUTH", b"default", password()]),
        request(&[b"auth", password()]),
        request(&[b"Auth", b"default", password()]),
    ] {
        with_password(|connection| {
            exchange(connection, &command, OK);
            get(connection, b"never-set", MISSING);
            exchange(connection, &command, OK);
            run(connection, "PING", b"+PONG\r\n");
        });
    }
}

#[test]
fn a_wrong_password() {
    let longer = [password(), b"x"].concat();
    let with_zero = [password(), b"\0"].concat();
    let small = PASSWORD.to_lowercase();
    let wrong: [&[u8]; 7] = [
        b"",
        b"wrong",
        b"made",
        &password()[..password().len() - 1],
        &longer,
        &with_zero,
        small.as_bytes(),
    ];
    with_password(|connection| {
        for wrong in wrong {
            exchange(connection, &request(&[b"AUTH", wrong]), WRONG);
            exchange(connection, &request(&[b"AUTH", b"default", wrong]), WRONG);
            run(connection, "GET never-set", NO_LOGIN);
        }
        exchange(connection, &auth(), OK);
        get(connection, b"never-set", MISSING);
    });
}

#[test]
fn another_user() {
    with_password(|connection| {
        for user in ["other", "Default", "DEFAULT", ""] {
            let command = request(&[b"AUTH", user.as_bytes(), password()]);
            exchange(connection, &command, WRONG);
            let command = [
                b"HELLO",
                b"3".as_slice(),
                b"AUTH",
                user.as_bytes(),
                password(),
            ];
            exchange(connection, &request(&command), WRONG);
        }
        run(connection, "GET never-set", NO_LOGIN);
    });
}

#[test]
fn a_failed_login_after_a_good_one() {
    logged_in(|connection| {
        for (line, error) in [
            ("AUTH wrong", WRONG),
            ("AUTH default wrong", WRONG),
            ("AUTH other wrong", WRONG),
            ("HELLO 2 AUTH default wrong", WRONG),
            ("AUTH", AUTH_COUNT),
            ("AUTH a b c", SYNTAX),
        ] {
            run(connection, line, error);
            get(connection, b"never-set", MISSING);
        }
    });
}

#[test]
fn hello_with_the_right_password() {
    let commands: [&[&[u8]]; 5] = [
        &[b"HELLO", b"2", b"AUTH", b"default", password()],
        &[b"HELLO", b"3", b"AUTH", b"default", password()],
        &[b"hello", b"3", b"auth", b"default", password()],
        &[
            b"HELLO",
            b"3",
            b"AUTH",
            b"default",
            password(),
            b"SETNAME",
            b"app",
        ],
        &[
            b"HELLO",
            b"3",
            b"SETNAME",
            b"app",
            b"AUTH",
            b"default",
            password(),
        ],
    ];
    for command in commands {
        with_password(|connection| {
            hello(connection, command);
            let missing = if command[1] == b"3" {
                RESP3_MISSING
            } else {
                MISSING
            };
            get(connection, b"never-set", missing);
        });
    }
}

#[test]
fn hello_with_a_wrong_password() {
    with_password(|connection| {
        for line in [
            "HELLO 3 AUTH default wrong",
            "HELLO 3 AUTH default wrong SETNAME app",
            "HELLO 3 SETNAME app AUTH default wrong",
        ] {
            run(connection, line, WRONG);
            run(connection, "GET never-set", NO_LOGIN);
        }
        exchange(connection, &auth(), OK);
        get(connection, b"never-set", MISSING);
        hello(connection, &[b"HELLO", b"3"]);
        run(connection, "HELLO 2 AUTH default wrong", WRONG);
        run(connection, "HELLO 2 AUTH default wrong SETNAME app", WRONG);
        get(connection, b"never-set", RESP3_MISSING);
    });
}

#[test]
fn a_refused_hello_does_not_log_in() {
    let commands: [(&[&[u8]], &[u8]); 5] = [
        (
            &[b"HELLO", b"4", b"AUTH", b"default", password()],
            UNSUPPORTED,
        ),
        (&[b"HELLO", b"AUTH", b"default", password()], NOT_A_NUMBER),
        (
            &[b"HELLO", b"3", b"AUTH", b"default", password(), b"text"],
            UNKNOWN_OPTION,
        ),
        (
            &[
                b"HELLO",
                b"3",
                b"AUTH",
                b"default",
                password(),
                b"SETNAME",
                b"my app",
            ],
            BAD_NAME,
        ),
        (
            &[b"HELLO", b"3", b"AUTH", password()],
            b"-ERR Syntax error in HELLO option 'AUTH'\r\n",
        ),
    ];
    with_password(|connection| {
        for (command, error) in commands {
            exchange(connection, &request(command), error);
            run(connection, "GET never-set", NO_LOGIN);
        }
    });
}

#[test]
fn the_last_password_of_hello_counts() {
    let default = b"default".as_slice();
    with_password(|connection| {
        let mut command = [
            b"HELLO",
            b"3".as_slice(),
            b"AUTH",
            default,
            password(),
            b"AUTH",
            default,
            b"wrong",
        ];
        exchange(connection, &request(&command), WRONG);
        run(connection, "GET never-set", NO_LOGIN);
        command.swap(4, 7);
        hello(connection, &command);
        get(connection, b"never-set", RESP3_MISSING);
    });
}

#[test]
fn auth_inside_a_transaction() {
    logged_in(|connection| {
        run(connection, "MULTI", OK);
        exchange(connection, &auth(), QUEUED);
        run(connection, "AUTH wrong", QUEUED);
        run(connection, "HELLO 3 AUTH default wrong", QUEUED);
        run(connection, "SET inside value", QUEUED);
        run(connection, "GET inside-never-set", QUEUED);
        run(
            connection,
            "EXEC",
            &[b"*5\r\n", OK, WRONG, WRONG, OK, MISSING].concat(),
        );
        get(connection, b"inside", &bulk(b"value"));
        run(connection, "MULTI", OK);
        run(connection, "AUTH", AUTH_COUNT);
        run(
            connection,
            "EXEC",
            b"-EXECABORT Transaction discarded because of previous errors.\r\n",
        );
    });
}

#[test]
fn auth_in_a_pipeline() {
    let set = request(&[b"SET", b"pipeline", b"value"]);
    let get = request(&[b"GET", b"pipeline"]);
    let wrong = request(&[b"AUTH", b"wrong"]);
    let value = bulk(b"value");
    with_password(|connection| {
        let requests = [auth(), set, get.clone()].concat();
        exchange(connection, &requests, &[OK, OK, &value].concat());
    });
    with_password(|connection| {
        let requests = [get.clone(), wrong, get.clone(), auth(), get].concat();
        let replies = [NO_LOGIN, WRONG, NO_LOGIN, OK, &value].concat();
        exchange(connection, &requests, &replies);
    });
}

#[test]
fn each_connection_logs_in_for_itself() {
    require_password(PASSWORD);
    on_connections(3, |connections| {
        let [first, second, third] = connections else {
            unreachable!()
        };
        exchange(first, &auth(), OK);
        set(first, b"itself", b"value");
        run(second, "GET itself", NO_LOGIN);
        hello(second, &[b"HELLO", b"3", b"AUTH", b"default", password()]);
        get(second, b"itself", &bulk(b"value"));
        run(third, "AUTH wrong", WRONG);
        run(third, "GET itself", NO_LOGIN);
        get(first, b"itself", &bulk(b"value"));
    });
}

#[test]
fn long_requests_before_the_login() {
    with_password(|connection| {
        let ten = [b"GET".as_slice(); 10];
        exchange(connection, &request(&ten), NO_LOGIN);
        let echo = request(&[b"ECHO", &[b'a'; 16384]]);
        exchange(connection, &echo, NO_LOGIN);
    });
    until_closed(|connection| {
        let error = b"-ERR Protocol error: unauthenticated multibulk length\r\n";
        exchange(connection, b"*11\r\n", error);
    });
    until_closed(|connection| {
        let error = b"-ERR Protocol error: unauthenticated bulk length\r\n";
        exchange(connection, b"*2\r\n$4\r\nAUTH\r\n$16385\r\n", error);
    });
}

#[test]
fn long_requests_after_the_login() {
    let long = [b'a'; 16385];
    logged_in(|connection| {
        exchange(connection, &request(&[b"ECHO", &long]), &bulk(&long));
        let mut del = [b"never-set".as_slice(); 12];
        del[0] = b"DEL";
        exchange(connection, &request(&del), b":0\r\n");
    });
}
