use support::{Connection, OK, on_connection, request, run};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const UNPAUSE_ARGUMENTS: &[u8] = b"-ERR wrong number of arguments for 'client|unpause' command\r\n";
const TRACKING_ARGUMENTS: &[u8] =
    b"-ERR wrong number of arguments for 'client|tracking' command\r\n";

fn hello_3(connection: &mut Connection) {
    let end = b"$9\r\nthe-reply\r\n";
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"the-reply"]));
    let mut reply = Vec::new();
    while !reply.ends_with(end) {
        reply.extend(connection.receive_exactly(1));
    }
    let shown = reply.escape_ascii();
    assert!(reply.starts_with(b"%"), "HELLO 3 was answered {shown}");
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
fn client_unpause_when_nothing_is_paused() {
    check_both(&[
        ("CLIENT UNPAUSE", OK),
        ("CLIENT UNPAUSE", OK),
        ("PING", b"+PONG\r\n"),
    ]);
}

#[test]
fn client_unpause_in_small_letters() {
    check_both(&[("client unpause", OK), ("Client Unpause", OK)]);
}

#[test]
fn client_unpause_with_a_wrong_number_of_arguments() {
    check_both(&[
        ("CLIENT UNPAUSE text", UNPAUSE_ARGUMENTS),
        ("CLIENT UNPAUSE ", UNPAUSE_ARGUMENTS),
        ("client unpause more text", UNPAUSE_ARGUMENTS),
        ("CLIENT UNPAUSE", OK),
    ]);
}

#[test]
fn client_tracking_off_when_it_was_never_on() {
    check_both(&[
        ("CLIENT TRACKING OFF", OK),
        ("CLIENT TRACKING OFF", OK),
        ("PING", b"+PONG\r\n"),
    ]);
}

#[test]
fn client_tracking_off_in_small_letters() {
    check_both(&[("client tracking off", OK), ("Client Tracking Off", OK)]);
}

#[test]
fn client_tracking_without_a_value() {
    check_both(&[
        ("CLIENT TRACKING", TRACKING_ARGUMENTS),
        ("client tracking", TRACKING_ARGUMENTS),
        ("CLIENT TRACKING OFF", OK),
    ]);
}

#[test]
fn client_tracking_with_a_value_that_is_neither_on_nor_off() {
    check_both(&[
        ("CLIENT TRACKING maybe", SYNTAX),
        ("CLIENT TRACKING 0", SYNTAX),
        ("CLIENT TRACKING ", SYNTAX),
        ("CLIENT TRACKING maybe OFF", SYNTAX),
        ("CLIENT TRACKING OFF", OK),
    ]);
}

#[test]
fn client_tracking_off_with_an_unknown_option() {
    check_both(&[
        ("CLIENT TRACKING OFF maybe", SYNTAX),
        ("CLIENT TRACKING OFF OFF", SYNTAX),
        ("CLIENT TRACKING OFF ", SYNTAX),
    ]);
}

#[test]
fn both_inside_a_transaction() {
    check_both(&[
        ("MULTI", OK),
        ("CLIENT UNPAUSE", QUEUED),
        ("CLIENT TRACKING OFF", QUEUED),
        ("client tracking off", QUEUED),
        ("CLIENT TRACKING maybe", QUEUED),
        ("CLIENT UNPAUSE", QUEUED),
        (
            "EXEC",
            b"*5\r\n+OK\r\n+OK\r\n+OK\r\n-ERR syntax error\r\n+OK\r\n",
        ),
    ]);
}

#[test]
fn a_wrong_number_of_arguments_inside_a_transaction() {
    for (line, error) in [
        ("CLIENT UNPAUSE text", UNPAUSE_ARGUMENTS),
        ("CLIENT TRACKING", TRACKING_ARGUMENTS),
    ] {
        check_both(&[("MULTI", OK), (line, error), ("EXEC", ABORTED)]);
    }
}
