use support::{
    Connection, MISSING, OK, bulk, get, on_connection, request, require_password, run, set,
};

const RESP3_MISSING: &[u8] = b"_\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const NO_PASSWORD: &[u8] = b"-ERR AUTH <password> called without any password configured for the \
    default user. Are you sure your configuration is correct?\r\n";
const WRONG: &[u8] = b"-WRONGPASS invalid username-password pair or user is disabled.\r\n";
const AUTH_COUNT: &[u8] = b"-ERR wrong number of arguments for 'auth' command\r\n";
const AUTH_OPTION: &[u8] = b"-ERR Syntax error in HELLO option 'AUTH'\r\n";
const SELECT_COUNT: &[u8] = b"-ERR wrong number of arguments for 'select' command\r\n";
const NO_DATABASE: &[u8] = b"-ERR DB index is out of range\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const TOO_LARGE: &[u8] =
    b"-ERR value is out of range, value must between -2147483648 and 2147483647\r\n";

fn without_password(exchanges: impl FnOnce(&mut Connection)) {
    require_password("");
    on_connection(exchanges);
}

fn check(steps: &[(&str, &[u8])]) {
    without_password(|connection| {
        for (line, reply) in steps {
            run(connection, line, reply);
        }
        get(connection, b"never-set", MISSING);
    });
}

fn hello(connection: &mut Connection, line: &str, start: &[u8]) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let end = bulk(b"the-reply");
    connection.send(&[request(&words), request(&[b"PING", b"the-reply"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
    assert!(
        reply.starts_with(start),
        "{line} was answered \"{}\"",
        reply.escape_ascii()
    );
}

#[test]
fn auth_with_a_password() {
    check(&[
        ("AUTH secret", NO_PASSWORD),
        ("auth secret", NO_PASSWORD),
        ("AUTH ", NO_PASSWORD),
    ]);
}

#[test]
fn auth_with_a_user() {
    check(&[
        ("AUTH default secret", OK),
        ("AUTH default ", OK),
        ("auth default other", OK),
        ("AUTH other secret", WRONG),
        ("AUTH Default secret", WRONG),
        ("AUTH  secret", WRONG),
    ]);
}

#[test]
fn auth_with_a_wrong_number_of_arguments() {
    check(&[
        ("AUTH", AUTH_COUNT),
        ("AUTH a b c", b"-ERR syntax error\r\n"),
    ]);
}

#[test]
fn hello_with_auth() {
    without_password(|connection| {
        hello(connection, "HELLO 3 AUTH default secret", b"%");
        get(connection, b"never-set", RESP3_MISSING);
        run(connection, "HELLO 2 AUTH other secret", WRONG);
        get(connection, b"never-set", RESP3_MISSING);
        hello(connection, "hello 2 auth default other SETNAME app", b"*");
        get(connection, b"never-set", MISSING);
        run(connection, "HELLO 3 SETNAME app AUTH other secret", WRONG);
        run(connection, "HELLO 3 AUTH", AUTH_OPTION);
        run(connection, "HELLO 3 AUTH default", AUTH_OPTION);
        get(connection, b"never-set", MISSING);
    });
}

#[test]
fn select_the_only_database() {
    without_password(|connection| {
        set(connection, b"selected", b"value");
        for (line, reply) in [
            ("SELECT 0", OK),
            ("select 0", OK),
            ("SELECT 1000", NO_DATABASE),
        ] {
            run(connection, line, reply);
            get(connection, b"selected", &bulk(b"value"));
        }
    });
}

#[test]
fn select_a_number_out_of_range() {
    check(&[
        ("SELECT -1", NO_DATABASE),
        ("SELECT 1000", NO_DATABASE),
        ("SELECT 2147483647", NO_DATABASE),
        ("SELECT -2147483648", NO_DATABASE),
        ("SELECT 2147483648", TOO_LARGE),
        ("SELECT -2147483649", TOO_LARGE),
        ("SELECT 9223372036854775807", TOO_LARGE),
        ("SELECT 9223372036854775808", NOT_A_NUMBER),
    ]);
}

#[test]
fn select_a_word() {
    check(&[
        ("SELECT word", NOT_A_NUMBER),
        ("SELECT ", NOT_A_NUMBER),
        ("SELECT 00", NOT_A_NUMBER),
        ("SELECT +0", NOT_A_NUMBER),
        ("SELECT -0", NOT_A_NUMBER),
        ("SELECT 0.0", NOT_A_NUMBER),
        ("SELECT 0x", NOT_A_NUMBER),
    ]);
}

#[test]
fn select_with_a_wrong_number_of_arguments() {
    check(&[
        ("SELECT", SELECT_COUNT),
        ("SELECT 0 0", SELECT_COUNT),
        ("select word 0", SELECT_COUNT),
    ]);
}

#[test]
fn inside_a_transaction() {
    let replies = [
        b"*6\r\n",
        OK,
        NO_DATABASE,
        NOT_A_NUMBER,
        NO_PASSWORD,
        OK,
        MISSING,
    ];
    check(&[
        ("MULTI", OK),
        ("SELECT 0", QUEUED),
        ("SELECT 1000", QUEUED),
        ("SELECT word", QUEUED),
        ("AUTH secret", QUEUED),
        ("AUTH default secret", QUEUED),
        ("GET never-set", QUEUED),
        ("EXEC", &replies.concat()),
    ]);
}

#[test]
fn a_wrong_number_of_arguments_ends_the_transaction() {
    for (line, error) in [("SELECT", SELECT_COUNT), ("AUTH", AUTH_COUNT)] {
        check(&[
            ("MULTI", OK),
            ("SET never-set value", QUEUED),
            (line, error),
            ("EXEC", ABORTED),
        ]);
    }
}
