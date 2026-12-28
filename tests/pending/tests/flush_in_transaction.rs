use support::{Connection, MISSING, OK, on_connections, run};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const EMPTY: &[u8] = b"*0\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";

fn exec(connection: &mut Connection, steps: &[(&str, &[u8])]) {
    run(connection, "MULTI", OK);
    for (line, _) in steps {
        run(connection, line, QUEUED);
    }
    let mut replies = format!("*{}\r\n", steps.len()).into_bytes();
    replies.extend(steps.iter().flat_map(|(_, reply)| *reply));
    run(connection, "EXEC", &replies);
}

#[test]
fn commands_for_all_keys_inside_a_transaction() {
    on_connections(2, |connections| {
        let [connection, other] = connections else {
            unreachable!()
        };
        for form in ["FLUSHALL", "FLUSHDB", "FLUSHALL ASYNC", "FLUSHDB SYNC"] {
            run(connection, "SET before value EX 5000", OK);
            exec(
                connection,
                &[
                    ("KEYS *", b"*1\r\n$6\r\nbefore\r\n"),
                    ("DBSIZE", ONE),
                    ("RANDOMKEY", b"$6\r\nbefore\r\n"),
                    ("SET second value", OK),
                    ("DBSIZE", b":2\r\n"),
                    ("KEYS s*", b"*1\r\n$6\r\nsecond\r\n"),
                    ("FLUSHALL never", SYNTAX),
                    ("DBSIZE", b":2\r\n"),
                    (form, OK),
                    ("KEYS *", EMPTY),
                    ("DBSIZE", ZERO),
                    ("RANDOMKEY", MISSING),
                    ("GET before", MISSING),
                    ("SET after value", OK),
                    ("KEYS *", b"*1\r\n$5\r\nafter\r\n"),
                    ("DBSIZE", ONE),
                    ("TTL after", b":-1\r\n"),
                ],
            );
            run(connection, "KEYS *", b"*1\r\n$5\r\nafter\r\n");

            run(connection, "MULTI", OK);
            run(connection, form, QUEUED);
            run(other, "DBSIZE", ONE);
            run(connection, "DISCARD", OK);
            run(other, "GET after", b"$5\r\nvalue\r\n");

            run(connection, "MULTI", OK);
            run(connection, form, QUEUED);
            run(other, "SET late value", OK);
            run(other, "DBSIZE", b":2\r\n");
            run(connection, "EXEC", b"*1\r\n+OK\r\n");
            run(other, "DBSIZE", ZERO);
        }
    });
}
