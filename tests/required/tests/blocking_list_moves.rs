use std::time::{Duration, Instant};
use support::{
    Connection, OK, array, bulk, check, exchange, expect_list, on_connection, on_connections,
    request, run,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const TWO: &[u8] = b":2\r\n";
const THREE: &[u8] = b":3\r\n";
const FIVE: &[u8] = b":5\r\n";
const NOTHING: &[u8] = b"*-1\r\n";
const NULL: &[u8] = b"_\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NO_KEYS: &[u8] = b"-ERR numkeys should be greater than 0\r\n";
const NO_COUNT: &[u8] = b"-ERR count should be greater than 0\r\n";
const NO_TIMEOUT: &[u8] = b"-ERR timeout is not a float or out of range\r\n";
const NEGATIVE: &[u8] = b"-ERR timeout is negative\r\n";
const TOO_LONG: &[u8] = b"-ERR timeout is out of range\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const MOVE_WORDS: &[u8] = b"-ERR wrong number of arguments for 'blmove' command\r\n";
const PUSH_WORDS: &[u8] = b"-ERR wrong number of arguments for 'brpoplpush' command\r\n";
const POP_WORDS: &[u8] = b"-ERR wrong number of arguments for 'blmpop' command\r\n";

fn popped(key: &str, values: &[&str]) -> Vec<u8> {
    [b"*2\r\n".to_vec(), bulk(key.as_bytes()), array(values)].concat()
}

fn wait(connection: &mut Connection, line: &str) {
    println!("{line}");
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    connection.expect_nothing_more();
}

fn run_all(connection: &mut Connection, steps: &[(&str, &[u8])]) {
    for (line, reply) in steps {
        println!("{line}");
        run(connection, line, reply);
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

fn check_timeouts(connection: &mut Connection, reply: &[u8]) {
    for line in [
        "BLMOVE timeouts timeouts-target LEFT RIGHT 0.05",
        "BRPOPLPUSH timeouts timeouts-target 0.05",
        "BLMPOP 0.05 2 timeouts timeouts-other LEFT COUNT 2",
    ] {
        println!("{line}");
        let start = Instant::now();
        run(connection, line, reply);
        assert!(start.elapsed() >= Duration::from_millis(50), "too early");
    }
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn read_value(connection: &mut Connection) -> String {
    let line = read_line(connection);
    if let Some(count) = line.strip_prefix('*') {
        let count = count.parse().unwrap();
        let values: Vec<_> = (0..count).map(|_| read_value(connection)).collect();
        return format!("[{}]", values.join(" "));
    }
    match line.starts_with('$') {
        true => read_line(connection),
        false => line,
    }
}

#[test]
fn moves_in_all_directions() {
    on_connection(|connection| {
        for (sides, value, source, target) in [
            ("LEFT LEFT", "a", ["b", "c"], ["a", "x", "y"]),
            ("LEFT RIGHT", "a", ["b", "c"], ["x", "y", "a"]),
            ("RIGHT LEFT", "c", ["a", "b"], ["c", "x", "y"]),
            ("right Right", "c", ["a", "b"], ["x", "y", "c"]),
        ] {
            run(connection, "RPUSH sides a b c", THREE);
            run(connection, "RPUSH sides-target x y", TWO);
            let line = format!("BLMOVE sides sides-target {sides} 0");
            run_all(connection, &[(&line, &bulk(value.as_bytes()))]);
            expect_list(connection, b"sides", &source);
            expect_list(connection, b"sides-target", &target);
            run(connection, "DEL sides sides-target", TWO);
        }
    });
}

#[test]
fn brpoplpush_with_values_present() {
    on_connection(|connection| {
        run(connection, "RPUSH present a b", TWO);
        run(
            connection,
            "BRPOPLPUSH present present-target 0",
            &bulk(b"b"),
        );
        run(
            connection,
            "BRPOPLPUSH present present-target 0",
            &bulk(b"a"),
        );
        run(connection, "EXISTS present", ZERO);
        expect_list(connection, b"present-target", &["a", "b"]);
    });
}

#[test]
fn the_same_key_as_source_and_target() {
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        run(other, "RPUSH same a b c", THREE);
        run(other, "BLMOVE same same LEFT RIGHT 0", &bulk(b"a"));
        expect_list(other, b"same", &["b", "c", "a"]);
        run(other, "BRPOPLPUSH same same 0", &bulk(b"a"));
        run(other, "BLMOVE same same LEFT LEFT 0", &bulk(b"a"));
        expect_list(other, b"same", &["a", "b", "c"]);
        run(other, "DEL same", ONE);
        wait(waiting, "BLMOVE same same LEFT RIGHT 0");
        run(other, "RPUSH same a b c", THREE);
        waiting.expect_reply(&bulk(b"a"));
        expect_list(other, b"same", &["b", "c", "a"]);
    });
}

#[test]
fn blmpop_with_values_present() {
    on_connection(|connection| {
        run(connection, "RPUSH pop a b c d e f", b":6\r\n");
        run(connection, "RPUSH pop-other x y", TWO);
        for (line, key, values) in [
            ("BLMPOP 0 1 pop LEFT", "pop", &["a"][..]),
            ("BLMPOP 0 1 pop right", "pop", &["f"]),
            ("BLMPOP 0 2 pop pop-other LEFT COUNT 2", "pop", &["b", "c"]),
            ("BLMPOP 0 2 pop-none pop RIGHT count 9", "pop", &["e", "d"]),
            ("BLMPOP 0 2 pop pop-other RIGHT", "pop-other", &["y"]),
        ] {
            run_all(connection, &[(line, &popped(key, values))]);
        }
        run(connection, "EXISTS pop", ZERO);
        expect_list(connection, b"pop-other", &["x"]);
    });
}

#[test]
fn a_push_wakes_a_waiting_move() {
    on_connections(3, |connections| {
        let [first, second, other] = connections else {
            unreachable!()
        };
        run(other, "RPUSH wake-target x", ONE);
        wait(first, "BLMOVE wake-a wake-target RIGHT RIGHT 0");
        wait(second, "BRPOPLPUSH wake-b wake-target 0");
        run(other, "RPUSH wake-a a b", TWO);
        first.expect_reply(&bulk(b"b"));
        run(other, "LPUSH wake-b c d", TWO);
        second.expect_reply(&bulk(b"c"));
        expect_list(other, b"wake-a", &["a"]);
        expect_list(other, b"wake-b", &["d"]);
        expect_list(other, b"wake-target", &["c", "x", "b"]);
    });
}

#[test]
fn a_push_of_several_values_wakes_blmpop() {
    on_connections(3, |connections| {
        let [left, right, other] = connections else {
            unreachable!()
        };
        wait(left, "BLMPOP 0 2 several-none several LEFT COUNT 2");
        wait(right, "BLMPOP 0 1 several RIGHT COUNT 2");
        run(other, "RPUSH several a b c d e", FIVE);
        left.expect_reply(&popped("several", &["a", "b"]));
        right.expect_reply(&popped("several", &["e", "d"]));
        expect_list(other, b"several", &["c"]);
    });
}

#[test]
fn blmpop_takes_the_first_of_its_keys_after_exec() {
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        wait(waiting, "BLMPOP 0 2 keys-a keys-b LEFT COUNT 5");
        run(other, "MULTI", OK);
        run(other, "RPUSH keys-b x", QUEUED);
        run(other, "RPUSH keys-a a b", QUEUED);
        run(other, "EXEC", b"*2\r\n:1\r\n:2\r\n");
        waiting.expect_reply(&popped("keys-a", &["a", "b"]));
        expect_list(other, b"keys-b", &["x"]);
    });
}

#[test]
fn a_chain_of_waiting_clients() {
    on_connections(4, |connections| {
        let [first, second, third, other] = connections else {
            unreachable!()
        };
        wait(third, "BLMPOP 0 1 chain-c LEFT COUNT 5");
        wait(second, "BRPOPLPUSH chain-b chain-c 0");
        wait(first, "BLMOVE chain-a chain-b LEFT RIGHT 0");
        run(other, "RPUSH chain-a a b", TWO);
        first.expect_reply(&bulk(b"a"));
        second.expect_reply(&bulk(b"a"));
        third.expect_reply(&popped("chain-c", &["a"]));
        run(other, "EXISTS chain-b chain-c", ZERO);
        expect_list(other, b"chain-a", &["b"]);
    });
}

#[test]
fn clients_are_served_in_the_order_they_came() {
    on_connections(4, |connections| {
        let [first, second, third, other] = connections else {
            unreachable!()
        };
        wait(first, "BLMPOP 0 1 order LEFT");
        wait(second, "BLMOVE order order-target LEFT RIGHT 0");
        wait(third, "BRPOPLPUSH order order-target 0");
        run(other, "RPUSH order a", ONE);
        first.expect_reply(&popped("order", &["a"]));
        second.expect_nothing_more();
        run(other, "RPUSH order b c", TWO);
        second.expect_reply(&bulk(b"b"));
        third.expect_reply(&bulk(b"c"));
        expect_list(other, b"order-target", &["c", "b"]);
    });
}

#[test]
fn replies_after_the_timeout() {
    on_connection(|connection| {
        check_timeouts(connection, NOTHING);
        hello_3(connection);
        check_timeouts(connection, NULL);
        run(connection, "EXISTS timeouts timeouts-target", ZERO);
    });
}

#[test]
fn wrong_types_with_the_value_there() {
    on_connection(|connection| {
        run(connection, "SET types value", OK);
        run(connection, "RPUSH types-list a b", TWO);
        run_all(
            connection,
            &[
                ("BLMOVE types-list types LEFT RIGHT 0", WRONG_TYPE),
                ("BRPOPLPUSH types-list types 0", WRONG_TYPE),
                ("BLMOVE types types-list LEFT RIGHT 0", WRONG_TYPE),
                ("BRPOPLPUSH types types-list 0", WRONG_TYPE),
                ("BLMPOP 0 2 types-none types LEFT", WRONG_TYPE),
                ("BLMOVE types-none types LEFT RIGHT 0.01", NOTHING),
            ],
        );
        expect_list(connection, b"types-list", &["a", "b"]);
        run(connection, "GET types", b"$5\r\nvalue\r\n");
    });
}

#[test]
fn a_target_of_the_wrong_type_when_the_value_comes_later() {
    on_connections(3, |connections| {
        let [first, second, other] = connections else {
            unreachable!()
        };
        run(other, "SET late-target value", OK);
        wait(first, "BLMOVE late late-target LEFT RIGHT 0");
        wait(second, "BLMPOP 0 1 late LEFT");
        run(other, "RPUSH late a b", TWO);
        first.expect_reply(WRONG_TYPE);
        second.expect_reply(&popped("late", &["a"]));
        expect_list(other, b"late", &["b"]);
        run(other, "GET late-target", b"$5\r\nvalue\r\n");
    });
}

#[test]
fn wrong_numbers_of_words() {
    check(&[
        ("BLMOVE", MOVE_WORDS),
        ("BLMOVE words words LEFT RIGHT", MOVE_WORDS),
        ("BLMOVE words words LEFT RIGHT 0 1", MOVE_WORDS),
        ("BRPOPLPUSH", PUSH_WORDS),
        ("BRPOPLPUSH words words", PUSH_WORDS),
        ("BRPOPLPUSH words words 0 1", PUSH_WORDS),
        ("BLMPOP", POP_WORDS),
        ("BLMPOP 0 1 words", POP_WORDS),
    ]);
}

#[test]
fn wrong_directions_and_timeouts() {
    check(&[
        ("BLMOVE wrong wrong up RIGHT 0", SYNTAX),
        ("BLMOVE wrong wrong LEFT up 0", SYNTAX),
        ("BLMOVE wrong wrong LEFT up text", SYNTAX),
        ("BLMOVE wrong wrong LEFT RIGHT text", NO_TIMEOUT),
        ("BLMOVE wrong wrong LEFT RIGHT -1", NEGATIVE),
        ("BLMOVE wrong wrong LEFT RIGHT 1e300", TOO_LONG),
        ("BRPOPLPUSH wrong wrong text", NO_TIMEOUT),
        ("BRPOPLPUSH wrong wrong -1", NEGATIVE),
        ("BLMPOP text 1 wrong LEFT", NO_TIMEOUT),
        ("BLMPOP -1 1 wrong LEFT", NEGATIVE),
    ]);
}

#[test]
fn wrong_keys_and_counts_of_blmpop() {
    check(&[
        ("BLMPOP 0 0 counts LEFT", NO_KEYS),
        ("BLMPOP 0 -1 counts LEFT", NO_KEYS),
        ("BLMPOP 0 text counts LEFT", NO_KEYS),
        ("BLMPOP -1 0 counts LEFT", NO_KEYS),
        ("BLMPOP 0 2 counts LEFT", SYNTAX),
        ("BLMPOP 0 1 counts counts LEFT", SYNTAX),
        ("BLMPOP text 1 counts up", SYNTAX),
        ("BLMPOP 0 1 counts LEFT COUNT", SYNTAX),
        ("BLMPOP 0 1 counts LEFT COUNT 1 COUNT 1", SYNTAX),
        ("BLMPOP 0 1 counts LEFT text 1", SYNTAX),
        ("BLMPOP 0 1 counts LEFT COUNT 0", NO_COUNT),
        ("BLMPOP 0 1 counts LEFT COUNT -1", NO_COUNT),
        ("BLMPOP 0 1 counts LEFT COUNT text", NO_COUNT),
    ]);
}

#[test]
fn inside_multi_nothing_waits() {
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        for line in [
            "BLMOVE multi multi-target LEFT RIGHT 0",
            "BRPOPLPUSH multi multi-target 0",
            "BLMPOP 0 1 multi LEFT",
            "RPUSH multi a b c",
            "BLMOVE multi multi-target LEFT RIGHT 0",
            "BRPOPLPUSH multi multi-target 0",
            "BLMPOP 0 2 multi multi-target LEFT COUNT 2",
        ] {
            run(connection, line, QUEUED);
        }
        let replies = [
            b"*7\r\n$-1\r\n$-1\r\n*-1\r\n:3\r\n".to_vec(),
            bulk(b"a"),
            bulk(b"c"),
            popped("multi", &["b"]),
        ];
        exchange(connection, &request(&[b"EXEC"]), &replies.concat());
        expect_list(connection, b"multi-target", &["c", "a"]);
    });
}

#[test]
fn words_and_key_positions_in_command_info() {
    on_connection(|connection| {
        for (name, words, keys) in [
            ("blmove", ":6", [":1", ":2", ":1"]),
            ("brpoplpush", ":4", [":1", ":2", ":1"]),
            ("blmpop", ":-5", [":0", ":0", ":0"]),
        ] {
            connection.send(&request(&[b"COMMAND", b"INFO", name.as_bytes()]));
            connection.expect_reply(b"*1\r\n*");
            let count = read_line(connection).parse().unwrap();
            let parts: Vec<_> = (0..count).map(|_| read_value(connection)).collect();
            assert_eq!(parts[..2], [name, words]);
            assert_eq!(parts[3..6], keys, "keys of {name}");
        }
    });
}
