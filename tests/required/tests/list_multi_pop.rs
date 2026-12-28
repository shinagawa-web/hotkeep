use support::{
    Connection, OK, array, bulk, check, exchange, expect_list, expect_seconds_left, on_connection,
    on_connections, request, run,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const NOTHING: &[u8] = b"*-1\r\n";
const NULL: &[u8] = b"_\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const PONG: &[u8] = b"*1\r\n+PONG\r\n";
const REFUSED: &[u8] = b"*-1\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NO_KEYS: &[u8] = b"-ERR numkeys should be greater than 0\r\n";
const NO_COUNT: &[u8] = b"-ERR count should be greater than 0\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const ARGUMENTS: &[u8] = b"-ERR wrong number of arguments for 'lmpop' command\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";

fn popped(key: &str, values: &[impl AsRef<[u8]>]) -> Vec<u8> {
    [b"*2\r\n".to_vec(), bulk(key.as_bytes()), array(values)].concat()
}

fn pop(connection: &mut Connection, arguments: &str, key: &str, values: &[&str]) {
    let line = format!("LMPOP {arguments}");
    println!("{line}");
    run(connection, &line, &popped(key, values));
}

fn push(connection: &mut Connection, key: &str, values: &str) {
    let reply = format!(":{}\r\n", values.split(' ').count());
    run(
        connection,
        &format!("RPUSH {key} {values}"),
        reply.as_bytes(),
    );
}

fn check_errors(connection: &mut Connection, errors: &[(&str, &[u8])]) {
    for (arguments, error) in errors {
        println!("{arguments}");
        run(connection, &format!("LMPOP {arguments}"), error);
    }
}

fn hello_3(connection: &mut Connection) {
    let end = bulk(b"end of hello");
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"end of hello"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
}

fn check_watched(key: &str, line: &str, reply: &[u8], result: &[u8]) {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        println!("{line}");
        run(watcher, &format!("WATCH {key}"), OK);
        run(other, line, reply);
        run(watcher, "MULTI", OK);
        run(watcher, "PING", QUEUED);
        run(watcher, "EXEC", result);
    });
}

#[test]
fn left_and_right() {
    on_connection(|connection| {
        push(connection, "sides", "a b c d e");
        pop(connection, "1 sides LEFT", "sides", &["a"]);
        pop(connection, "1 sides RIGHT", "sides", &["e"]);
        expect_list(connection, b"sides", &["b", "c", "d"]);
        pop(connection, "1 sides left", "sides", &["b"]);
        pop(connection, "1 sides Right", "sides", &["d"]);
        run(connection, "lmpop 1 sides LEFT", &popped("sides", &["c"]));
        run(connection, "EXISTS sides", ZERO);
        run(connection, "LMPOP 1 sides LEFT", NOTHING);
    });
}

#[test]
fn counts() {
    on_connection(|connection| {
        push(connection, "counts", "a b c d e f g");
        pop(connection, "1 counts LEFT COUNT 1", "counts", &["a"]);
        pop(connection, "1 counts LEFT COUNT 2", "counts", &["b", "c"]);
        pop(connection, "1 counts RIGHT COUNT 2", "counts", &["g", "f"]);
        expect_list(connection, b"counts", &["d", "e"]);
        pop(connection, "1 counts RIGHT count 2", "counts", &["e", "d"]);
        run(connection, "EXISTS counts", ZERO);
        push(connection, "counts", "a b");
        pop(connection, "1 counts LEFT COUNT 3", "counts", &["a", "b"]);
        run(connection, "TYPE counts", b"+none\r\n");
        push(connection, "counts", "a b");
        let line = "1 counts RIGHT COUNT 9223372036854775807";
        pop(connection, line, "counts", &["b", "a"]);
        run(connection, "EXISTS counts", ZERO);
    });
}

#[test]
fn the_first_list_that_is_not_empty() {
    on_connection(|connection| {
        push(connection, "first-a", "a b");
        push(connection, "first-b", "x y z");
        let line = "3 first-none first-a first-b LEFT COUNT 5";
        pop(connection, line, "first-a", &["a", "b"]);
        expect_list(connection, b"first-b", &["x", "y", "z"]);
        pop(connection, line, "first-b", &["x", "y", "z"]);
        run(connection, &format!("LMPOP {line}"), NOTHING);
        push(connection, "first-a", "a");
        push(connection, "first-b", "x y");
        pop(connection, "2 first-b first-a RIGHT", "first-b", &["y"]);
        pop(connection, "2 first-b first-b RIGHT", "first-b", &["x"]);
        pop(connection, "2 first-b first-a RIGHT", "first-a", &["a"]);
    });
}

#[test]
fn missing_keys() {
    check(&[
        ("LMPOP 1 missing LEFT", NOTHING),
        ("LMPOP 1 missing RIGHT COUNT 2", NOTHING),
        ("LMPOP 3 missing missing-other missing LEFT", NOTHING),
        ("EXISTS missing missing-other", ZERO),
    ]);
}

#[test]
fn long_lists_and_large_values() {
    on_connection(|connection| {
        for (key, size) in [("long-small", 4), ("long-large", 500)] {
            let mut values: Vec<_> = (0..600).map(|number| format!("{number:0size$}")).collect();
            push(connection, key, &values.join(" "));
            let line = format!("LMPOP 1 {key} LEFT COUNT 250");
            let left: Vec<_> = values.drain(..250).collect();
            run(connection, &line, &popped(key, &left));
            let line = format!("LMPOP 1 {key} RIGHT COUNT 250");
            let mut right = values.split_off(100);
            right.reverse();
            run(connection, &line, &popped(key, &right));
            expect_list(connection, key.as_bytes(), &values);
            run(
                connection,
                &format!("LMPOP 1 {key} LEFT COUNT 101"),
                &popped(key, &values),
            );
            run(connection, &format!("EXISTS {key}"), ZERO);
        }
    });
}

#[test]
fn bytes_that_are_no_text() {
    on_connection(|connection| {
        let key = b"bytes\r\n\0\xff";
        let values: [&[u8]; 3] = [b"", b"\0\r\n", b"\xff\xfe"];
        let line = [&[b"RPUSH", key.as_slice()], values.as_slice()].concat();
        exchange(connection, &request(&line), b":3\r\n");
        let reply = [b"*2\r\n".to_vec(), bulk(key), array(&values)].concat();
        let line = request(&[b"LMPOP", b"1", key, b"LEFT", b"COUNT", b"3"]);
        exchange(connection, &line, &reply);
    });
}

#[test]
fn the_expiry_stays_until_the_list_is_empty() {
    on_connection(|connection| {
        push(connection, "expiry", "a b c");
        run(connection, "EXPIRE expiry 5000", ONE);
        pop(connection, "1 expiry LEFT COUNT 2", "expiry", &["a", "b"]);
        expect_seconds_left(connection, "expiry", 5000);
        pop(connection, "1 expiry LEFT", "expiry", &["c"]);
        push(connection, "expiry", "d");
        run(connection, "TTL expiry", b":-1\r\n");
    });
}

#[test]
fn keys_named_like_the_words() {
    on_connection(|connection| {
        push(connection, "LEFT", "a b c");
        push(connection, "COUNT", "x y");
        pop(connection, "1 LEFT LEFT", "LEFT", &["a"]);
        pop(connection, "2 LEFT COUNT RIGHT COUNT 1", "LEFT", &["c"]);
        pop(
            connection,
            "2 COUNT LEFT LEFT COUNT 2",
            "COUNT",
            &["x", "y"],
        );
        run(connection, "LMPOP 1 LEFT COUNT 1", SYNTAX);
        expect_list(connection, b"LEFT", &["b"]);
    });
}

#[test]
fn wrong_types_before_and_after() {
    on_connection(|connection| {
        run(connection, "SET types-string value", OK);
        run(connection, "SADD types-set a", ONE);
        run(connection, "HSET types-hash a b", ONE);
        run(connection, "ZADD types-sorted 1 a", ONE);
        push(connection, "types-list", "a b");
        check_errors(
            connection,
            &[
                ("1 types-string LEFT", WRONG_TYPE),
                ("1 types-set LEFT", WRONG_TYPE),
                ("1 types-hash RIGHT", WRONG_TYPE),
                ("1 types-sorted RIGHT COUNT 2", WRONG_TYPE),
                ("2 types-none types-string LEFT", WRONG_TYPE),
                ("2 types-string types-none LEFT", WRONG_TYPE),
                ("2 types-string types-list LEFT", WRONG_TYPE),
            ],
        );
        expect_list(connection, b"types-list", &["a", "b"]);
        let line = "2 types-list types-string LEFT COUNT 5";
        pop(connection, line, "types-list", &["a", "b"]);
        check_errors(connection, &[(line, WRONG_TYPE)]);
        run(connection, "GET types-string", b"$5\r\nvalue\r\n");
    });
}

#[test]
fn wrong_numbers_of_keys_and_sides() {
    on_connection(|connection| {
        push(connection, "numbers", "a b");
        check_errors(
            connection,
            &[
                ("0 numbers LEFT", NO_KEYS),
                ("-1 numbers LEFT", NO_KEYS),
                ("text numbers LEFT", NO_KEYS),
                ("1.5 numbers LEFT", NO_KEYS),
                ("9223372036854775808 numbers LEFT", NO_KEYS),
                ("2 numbers LEFT", SYNTAX),
                ("3 numbers LEFT COUNT 1", SYNTAX),
                ("2147483647 numbers LEFT", SYNTAX),
                ("9223372036854775807 numbers LEFT", SYNTAX),
                ("1 numbers numbers LEFT", SYNTAX),
                ("1 numbers text", SYNTAX),
                ("1 numbers COUNT 1", SYNTAX),
                ("1 numbers COUNT 1 LEFT", SYNTAX),
                ("2 numbers numbers", SYNTAX),
            ],
        );
        expect_list(connection, b"numbers", &["a", "b"]);
    });
}

#[test]
fn wrong_numbers_of_arguments() {
    check(&[
        ("LMPOP", ARGUMENTS),
        ("LMPOP 1", ARGUMENTS),
        ("LMPOP 1 arguments", ARGUMENTS),
        ("LMPOP 0 arguments", ARGUMENTS),
        ("LMPOP text LEFT", ARGUMENTS),
    ]);
}

#[test]
fn wrong_counts_and_options() {
    on_connection(|connection| {
        push(connection, "options", "a b");
        check_errors(
            connection,
            &[
                ("1 options LEFT COUNT 0", NO_COUNT),
                ("1 options LEFT COUNT -1", NO_COUNT),
                ("1 options LEFT COUNT text", NO_COUNT),
                ("1 options LEFT COUNT 1.5", NO_COUNT),
                ("1 options LEFT COUNT 9223372036854775808", NO_COUNT),
                ("1 options LEFT COUNT", SYNTAX),
                ("1 options LEFT COUNT 1 COUNT 1", SYNTAX),
                ("1 options LEFT COUNT 1 text", SYNTAX),
                ("1 options LEFT text", SYNTAX),
                ("1 options LEFT text 1", SYNTAX),
                ("1 options LEFT RIGHT", SYNTAX),
            ],
        );
        expect_list(connection, b"options", &["a", "b"]);
    });
}

#[test]
fn order_of_the_errors() {
    on_connection(|connection| {
        run(connection, "SET order value", OK);
        check_errors(
            connection,
            &[
                ("0 order text", NO_KEYS),
                ("0 order LEFT COUNT 0", NO_KEYS),
                ("1 order text COUNT 0", SYNTAX),
                ("1 order LEFT COUNT 0", NO_COUNT),
                ("1 order LEFT COUNT 0 text", NO_COUNT),
                ("1 order LEFT text COUNT 0", SYNTAX),
                ("1 order LEFT text", SYNTAX),
                ("1 order-none LEFT COUNT 0", NO_COUNT),
                ("1 order-none text", SYNTAX),
            ],
        );
    });
}

#[test]
fn inside_multi() {
    on_connection(|connection| {
        run(connection, "SET multi-string value", OK);
        run(connection, "MULTI", OK);
        for line in [
            "RPUSH multi a b c",
            "LMPOP 2 multi-none multi LEFT",
            "LMPOP 1 multi RIGHT COUNT 5",
            "LMPOP 1 multi LEFT",
            "LMPOP 1 multi-string LEFT",
            "LMPOP 1 multi LEFT COUNT 0",
            "LMPOP 0 multi LEFT",
        ] {
            run(connection, line, QUEUED);
        }
        let first = popped("multi", &["a"]);
        let others = popped("multi", &["c", "b"]);
        let replies = [
            b"*7\r\n:3\r\n",
            first.as_slice(),
            &others,
            NOTHING,
            WRONG_TYPE,
            NO_COUNT,
            NO_KEYS,
        ];
        exchange(connection, &request(&[b"EXEC"]), &replies.concat());
        run(connection, "MULTI", OK);
        run(connection, "LMPOP 1 multi", ARGUMENTS);
        run(connection, "EXEC", ABORTED);
    });
}

#[test]
fn after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        push(connection, "resp3", "a b c d");
        pop(connection, "1 resp3 LEFT", "resp3", &["a"]);
        pop(connection, "1 resp3 RIGHT COUNT 2", "resp3", &["d", "c"]);
        run(connection, "LMPOP 1 resp3-none LEFT", NULL);
        run(connection, "LMPOP 1 resp3 LEFT COUNT 0", NO_COUNT);
        run(connection, "MULTI", OK);
        run(connection, "LMPOP 1 resp3 LEFT", QUEUED);
        run(connection, "LMPOP 1 resp3 LEFT", QUEUED);
        let last = popped("resp3", &["b"]);
        let replies = [b"*2\r\n", last.as_slice(), NULL];
        exchange(connection, &request(&[b"EXEC"]), &replies.concat());
    });
}

#[test]
fn watch_sees_the_list_that_is_popped() {
    on_connection(|connection| {
        push(connection, "watched-a", "a b");
        push(connection, "watched-b", "x");
    });
    let line = "LMPOP 3 watched-none watched-a watched-b LEFT";
    let reply = |key, value| popped(key, &[value]);
    check_watched("watched-b", line, &reply("watched-a", "a"), PONG);
    check_watched("watched-a", line, &reply("watched-a", "b"), REFUSED);
    check_watched("watched-none", line, &reply("watched-b", "x"), PONG);
    check_watched("watched-none watched-a watched-b", line, NOTHING, PONG);
}

#[test]
fn watch_sees_nothing_after_an_error() {
    on_connection(|connection| {
        push(connection, "unseen", "a b");
        run(connection, "SET unseen-string value", OK);
    });
    let line = "LMPOP 1 unseen LEFT COUNT 0";
    check_watched("unseen", line, NO_COUNT, PONG);
    let line = "LMPOP 2 unseen-string unseen LEFT";
    check_watched("unseen unseen-string", line, WRONG_TYPE, PONG);
}
