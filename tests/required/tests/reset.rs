use support::{
    Connection, MISSING, OK, bulk, exchange, get, on_connection, on_connections, request, run, set,
};

const RESET: &[u8] = b"+RESET\r\n";
const RESP3_MISSING: &[u8] = b"_\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const NO_MULTI: &[u8] = b"-ERR EXEC without MULTI\r\n";
const RESET_COUNT: &[u8] = b"-ERR wrong number of arguments for 'reset' command\r\n";

fn hello_3(connection: &mut Connection) {
    let end = bulk(b"the-reply");
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"the-reply"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
    assert!(reply.starts_with(b"%"), "HELLO 3 was not answered in RESP3");
    get(connection, b"reset-never-set", RESP3_MISSING);
}

#[test]
fn reset() {
    on_connection(|connection| {
        for line in ["RESET", "reset", "Reset"] {
            run(connection, line, RESET);
        }
        exchange(connection, b"RESET\r\n", RESET);
        set(connection, b"reset-kept", b"value");
        run(connection, "RESET", RESET);
        get(connection, b"reset-kept", &bulk(b"value"));
    });
}

#[test]
fn reset_with_an_argument() {
    on_connection(|connection| {
        run(connection, "CLIENT SETNAME app", OK);
        hello_3(connection);
        run(connection, "RESET text", RESET_COUNT);
        run(connection, "reset a b", RESET_COUNT);
        run(connection, "CLIENT GETNAME", &bulk(b"app"));
        get(connection, b"reset-never-set", RESP3_MISSING);
    });
}

#[test]
fn reset_after_hello_3() {
    on_connection(|connection| {
        for _ in 0..2 {
            hello_3(connection);
            run(connection, "RESET", RESET);
            get(connection, b"reset-never-set", MISSING);
        }
    });
}

#[test]
fn reset_removes_the_name() {
    on_connection(|connection| {
        run(connection, "CLIENT SETNAME app", OK);
        run(connection, "RESET", RESET);
        run(connection, "CLIENT GETNAME", MISSING);
        run(connection, "CLIENT SETNAME other", OK);
        run(connection, "CLIENT GETNAME", &bulk(b"other"));
    });
}

#[test]
fn reset_inside_a_transaction() {
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        run(connection, "SET reset-inside value", QUEUED);
        run(connection, "RESET", RESET);
        get(connection, b"reset-inside", MISSING);
        run(connection, "EXEC", NO_MULTI);
        run(connection, "MULTI", OK);
        run(connection, "reset", RESET);
        run(connection, "DISCARD", b"-ERR DISCARD without MULTI\r\n");
    });
}

#[test]
fn reset_inside_a_transaction_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        run(connection, "MULTI", OK);
        run(connection, "GET reset-never-set", QUEUED);
        run(connection, "RESET", RESET);
        run(connection, "EXEC", NO_MULTI);
        get(connection, b"reset-never-set", MISSING);
    });
}

#[test]
fn reset_after_an_error_inside_a_transaction() {
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        run(
            connection,
            "GET",
            b"-ERR wrong number of arguments for 'get' command\r\n",
        );
        run(connection, "RESET", RESET);
        run(connection, "MULTI", OK);
        run(connection, "PING", QUEUED);
        run(connection, "EXEC", b"*1\r\n+PONG\r\n");
    });
}

#[test]
fn a_refused_reset_ends_the_transaction() {
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        run(connection, "SET reset-refused value", QUEUED);
        run(connection, "RESET text", RESET_COUNT);
        run(connection, "EXEC", ABORTED);
        get(connection, b"reset-refused", MISSING);
    });
}

#[test]
fn reset_forgets_watched_keys() {
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        run(first, "WATCH reset-before reset-after", OK);
        set(second, b"reset-before", b"value");
        run(first, "RESET", RESET);
        set(second, b"reset-after", b"value");
        run(first, "MULTI", OK);
        run(first, "GET reset-after", QUEUED);
        run(
            first,
            "EXEC",
            &[b"*1\r\n", bulk(b"value").as_slice()].concat(),
        );
    });
}

#[test]
fn a_key_watched_after_reset() {
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        run(first, "RESET", RESET);
        run(first, "WATCH reset-watched", OK);
        set(second, b"reset-watched", b"value");
        run(first, "MULTI", OK);
        run(first, "PING", QUEUED);
        run(first, "EXEC", b"*-1\r\n");
    });
}

#[test]
fn reset_in_a_pipeline() {
    let requests = [
        request(&[b"CLIENT", b"SETNAME", b"app"]),
        request(&[b"MULTI"]),
        request(&[b"SET", b"reset-pipeline", b"value"]),
        request(&[b"RESET"]),
        request(&[b"GET", b"reset-pipeline"]),
        request(&[b"CLIENT", b"GETNAME"]),
    ];
    let replies = [OK, OK, QUEUED, RESET, MISSING, MISSING];
    on_connection(|connection| {
        exchange(connection, &requests.concat(), &replies.concat());
    });
}

#[test]
fn reset_changes_only_its_own_connection() {
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        hello_3(second);
        run(second, "CLIENT SETNAME app", OK);
        run(second, "MULTI", OK);
        run(second, "GET reset-never-set", QUEUED);
        run(first, "RESET", RESET);
        run(second, "EXEC", &[b"*1\r\n", RESP3_MISSING].concat());
        run(second, "CLIENT GETNAME", &bulk(b"app"));
    });
}
