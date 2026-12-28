use support::{
    Connection, OK, array, bulk, check, exchange, expect_seconds_left, hgetall, on_connection,
    on_connections, request, run,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const TWO: &[u8] = b":2\r\n";
const THREE: &[u8] = b":3\r\n";
const NONE: &[u8] = b"*1\r\n$-1\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const COUNT: &[u8] =
    b"-ERR numfields should be greater than 0 and match the provided number of fields\r\n";
const ARGUMENTS: &[u8] = b"-ERR wrong number of arguments for 'hgetdel' command\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const RUN: &[u8] = b"*1\r\n+PONG\r\n";
const NOT_RUN: &[u8] = b"*-1\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";

fn hello_3(connection: &mut Connection) {
    let end = bulk(b"end of hello");
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"end of hello"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
}

fn check_watched(steps: &[(&str, &str, &[u8], bool)]) {
    on_connections(2, |connections| {
        for (key, line, reply, changes) in steps {
            println!("{line}");
            run(&mut connections[0], &format!("WATCH {key}"), OK);
            run(&mut connections[1], line, reply);
            run(&mut connections[0], "MULTI", OK);
            run(&mut connections[0], "PING", QUEUED);
            let result = if *changes { NOT_RUN } else { RUN };
            run(&mut connections[0], "EXEC", result);
        }
    });
}

#[test]
fn values_in_the_order_of_the_request() {
    on_connection(|connection| {
        run(connection, "HSET order a 1 b 2 c 3", THREE);
        run(
            connection,
            "HGETDEL order FIELDS 2 c a",
            &array(&["3", "1"]),
        );
        hgetall(connection, b"order", &[("b", "2")]);
        run(connection, "HLEN order", ONE);
        run(connection, "HSET order a 4", ONE);
        run(connection, "hgetdel order fields 1 a", &array(&["4"]));
        hgetall(connection, b"order", &[("b", "2")]);
    });
}

#[test]
fn missing_fields() {
    on_connection(|connection| {
        run(connection, "HSET missing a 1 b 2", TWO);
        let reply = b"*3\r\n$-1\r\n$1\r\n1\r\n$-1\r\n";
        run(connection, "HGETDEL missing FIELDS 3 x a A", reply);
        run(connection, "HGETDEL missing FIELDS 1 a", NONE);
        hgetall(connection, b"missing", &[("b", "2")]);
    });
}

#[test]
fn the_same_field_twice() {
    on_connection(|connection| {
        run(connection, "HSET twice a 1 b 2", TWO);
        let reply = b"*2\r\n$1\r\n1\r\n$-1\r\n";
        run(connection, "HGETDEL twice FIELDS 2 a a", reply);
        hgetall(connection, b"twice", &[("b", "2")]);
    });
}

#[test]
fn missing_keys() {
    check(&[
        ("HGETDEL none FIELDS 1 a", NONE),
        ("HGETDEL none FIELDS 2 a b", b"*2\r\n$-1\r\n$-1\r\n"),
        ("EXISTS none", ZERO),
    ]);
}

#[test]
fn key_goes_with_its_last_field() {
    on_connection(|connection| {
        run(connection, "HSET last a 1 b 2", TWO);
        run(connection, "EXPIRE last 5000", ONE);
        run(connection, "HGETDEL last FIELDS 1 a", &array(&["1"]));
        expect_seconds_left(connection, "last", 5000);
        let reply = b"*2\r\n$1\r\n2\r\n$-1\r\n";
        run(connection, "HGETDEL last FIELDS 2 b a", reply);
        run(connection, "EXISTS last", ZERO);
        run(connection, "TYPE last", b"+none\r\n");
        run(connection, "HSET last a 1", ONE);
        run(connection, "TTL last", b":-1\r\n");
    });
}

#[test]
fn bytes_and_empty_values() {
    let key = b"bytes\xff";
    on_connection(|connection| {
        let hset = request(&[b"HSET", key, b"\x00\xff", b"\r\n\xfe", b"", b""]);
        exchange(connection, &hset, TWO);
        let hgetdel = request(&[b"HGETDEL", key, b"FIELDS", b"2", b"", b"\x00\xff"]);
        exchange(connection, &hgetdel, &array(&[&b""[..], b"\r\n\xfe"]));
        exchange(connection, &request(&[b"EXISTS", key]), ZERO);
    });
}

#[test]
fn large_hashes() {
    let fields: Vec<_> = (0..1000).map(|number| format!("field-{number}")).collect();
    let mut hset: Vec<&[u8]> = vec![b"HSET", b"large"];
    hset.extend(fields.iter().flat_map(|field| [field.as_bytes(); 2]));
    let mut hgetdel: Vec<&[u8]> = vec![b"HGETDEL", b"large", b"FIELDS", b"999"];
    hgetdel.extend(fields[1..].iter().map(String::as_bytes));
    on_connection(|connection| {
        exchange(connection, &request(&hset), b":1000\r\n");
        exchange(connection, &request(&hgetdel), &array(&fields[1..]));
        hgetall(connection, b"large", &[("field-0", "field-0")]);
        let reply = array(&fields[..1]);
        run(connection, "HGETDEL large FIELDS 1 field-0", &reply);
        run(connection, "EXISTS large", ZERO);
    });
}

#[test]
fn wrong_types_and_errors() {
    on_connection(|connection| {
        run(connection, "HSET error a 1 b 2", TWO);
        run(connection, "SET error-text value", OK);
        run(connection, "RPUSH error-list value", ONE);
        run(connection, "HGETDEL error-text FIELDS 1 a", WRONG_TYPE);
        run(connection, "HGETDEL error-list FIELDS 2 a b", WRONG_TYPE);
        for key in ["error", "error-text", "error-missing"] {
            for (rest, error) in [
                ("OTHER 1 a", SYNTAX),
                ("OTHER x a", SYNTAX),
                ("1 a b", SYNTAX),
                ("FIELDS x a", NOT_A_NUMBER),
                ("FIELDS 1.5 a", NOT_A_NUMBER),
                ("FIELDS 9223372036854775808 a", NOT_A_NUMBER),
                ("FIELDS 0 a", COUNT),
                ("FIELDS -1 a", COUNT),
                ("FIELDS 2 a", COUNT),
                ("FIELDS 1 a b", COUNT),
                ("FIELDS 4294967297 a", COUNT),
                ("FIELDS 9223372036854775807 a", COUNT),
                ("FIELDS 1", ARGUMENTS),
                ("FIELDS 0", ARGUMENTS),
                ("a b", ARGUMENTS),
            ] {
                println!("{key} {rest}");
                run(connection, &format!("HGETDEL {key} {rest}"), error);
            }
            run(connection, &format!("HGETDEL {key}"), ARGUMENTS);
        }
        run(connection, "HGETDEL", ARGUMENTS);
        hgetall(connection, b"error", &[("a", "1"), ("b", "2")]);
    });
}

#[test]
fn in_a_transaction() {
    let replies = [b"*5\r\n", TWO, &array(&["1"]), NONE, COUNT, ONE].concat();
    check(&[
        ("MULTI", OK),
        ("HSET multi a 1 b 2", QUEUED),
        ("HGETDEL multi FIELDS 1 a", QUEUED),
        ("HGETDEL multi FIELDS 1 a", QUEUED),
        ("HGETDEL multi FIELDS 2 a", QUEUED),
        ("HLEN multi", QUEUED),
        ("EXEC", &replies),
    ]);
}

#[test]
fn what_watch_sees() {
    check(&[
        ("HSET watched a 1 b 2", TWO),
        ("SET watched-text value", OK),
    ]);
    check_watched(&[
        ("watched", "HGETDEL watched FIELDS 1 x", NONE, false),
        ("watched", "HGETDEL watched FIELDS 2 a", COUNT, false),
        (
            "watched",
            "HGETDEL watched FIELDS 1 a",
            &array(&["1"]),
            true,
        ),
        (
            "watched",
            "HGETDEL watched FIELDS 1 b",
            &array(&["2"]),
            true,
        ),
        ("watched", "HGETDEL watched FIELDS 1 b", NONE, false),
        (
            "watched-text",
            "HGETDEL watched-text FIELDS 1 a",
            WRONG_TYPE,
            false,
        ),
    ]);
}

#[test]
fn after_hello_3() {
    on_connection(|connection| {
        run(connection, "HSET hello a 1 b 2", TWO);
        hello_3(connection);
        let reply = b"*2\r\n_\r\n$1\r\n1\r\n";
        run(connection, "HGETDEL hello FIELDS 2 x a", reply);
        run(
            connection,
            "HGETDEL hello-missing FIELDS 1 a",
            b"*1\r\n_\r\n",
        );
    });
}
