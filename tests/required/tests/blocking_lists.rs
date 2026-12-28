use std::time::{Duration, Instant};
use support::{
    Connection, OK, array, bulk, check, exchange, expect_list, on_connection, on_connections,
    request, run,
};

const COMMANDS: [&str; 2] = ["BLPOP", "BRPOP"];
const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const TWO: &[u8] = b":2\r\n";
const THREE: &[u8] = b":3\r\n";
const NOTHING: &[u8] = b"*-1\r\n";
const NULL: &[u8] = b"_\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR timeout is not a float or out of range\r\n";
const TOO_LARGE: &[u8] = b"-ERR timeout is out of range\r\n";
const NEGATIVE: &[u8] = b"-ERR timeout is negative\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";

fn wait(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    connection.expect_nothing_more();
}

fn read_until(connection: &mut Connection, end: &str) -> String {
    connection.send(&request(&[b"PING", end.as_bytes()]));
    let end = bulk(end.as_bytes());
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
    String::from_utf8(reply).unwrap()
}

fn hello_3(connection: &mut Connection) {
    connection.send(&request(&[b"HELLO", b"3"]));
    read_until(connection, "end of hello");
}

fn check_timeouts(connection: &mut Connection, key: &str, reply: &[u8]) {
    for command in COMMANDS {
        for (timeout, least) in [("0.05", 50), ("5e-2", 50), ("0.0001", 0)] {
            println!("{command} {timeout}");
            let start = Instant::now();
            run(connection, &format!("{command} {key} {timeout}"), reply);
            let time = start.elapsed();
            assert!(time >= Duration::from_millis(least), "waited {time:?}");
        }
    }
}

#[test]
fn values_that_are_present() {
    check(&[
        ("RPUSH present a b c d", b":4\r\n"),
        ("BLPOP present 0", &array(&["present", "a"])),
        ("BRPOP present 0", &array(&["present", "d"])),
        ("blpop present 1.5", &array(&["present", "b"])),
        ("brpop present 1e1", &array(&["present", "c"])),
        ("EXISTS present", ZERO),
    ]);
}

#[test]
fn first_key_with_a_value_wins() {
    check(&[
        ("RPUSH first-b 1 2", TWO),
        ("RPUSH first-c 3 4", TWO),
        ("BLPOP first-a first-b first-c 0", &array(&["first-b", "1"])),
        ("BRPOP first-c first-b 0", &array(&["first-c", "4"])),
        ("BRPOP first-a first-b first-c 0", &array(&["first-b", "2"])),
        ("BLPOP first-a first-b first-c 0", &array(&["first-c", "3"])),
        ("EXISTS first-b first-c", ZERO),
    ]);
}

#[test]
fn short_timeouts() {
    on_connection(|connection| {
        check_timeouts(connection, "short", NOTHING);
        run(connection, "BLPOP short short-other 0.01", NOTHING);
        run(connection, "EXISTS short short-other", ZERO);
    });
}

#[test]
fn short_timeouts_in_resp3() {
    on_connection(|connection| {
        hello_3(connection);
        check_timeouts(connection, "short-resp3", NULL);
        run(connection, "RPUSH short-resp3 a", ONE);
        let reply = array(&["short-resp3", "a"]);
        run(connection, "BLPOP short-resp3 0", &reply);
    });
}

#[test]
fn values_after_a_timeout_stay() {
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        run(waiting, "BLPOP late 0.01", NOTHING);
        run(other, "RPUSH late a", ONE);
        waiting.expect_nothing_more();
        expect_list(other, b"late", &["a"]);
        run(waiting, "BRPOP late 0", &array(&["late", "a"]));
    });
}

#[test]
fn a_push_wakes_a_waiting_client() {
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        for (command, timeout) in [("BLPOP", "0"), ("BRPOP", "0"), ("BLPOP", "60")] {
            wait(waiting, &format!("{command} wake {timeout}"));
            run(other, "RPUSH wake a", ONE);
            waiting.expect_reply(&array(&["wake", "a"]));
            run(other, "EXISTS wake", ZERO);
        }
    });
}

#[test]
fn a_push_of_several_values() {
    let cases = [
        ("BLPOP", "RPUSH", "a", ["b", "c"]),
        ("BLPOP", "LPUSH", "c", ["b", "a"]),
        ("BRPOP", "RPUSH", "c", ["a", "b"]),
        ("BRPOP", "LPUSH", "a", ["c", "b"]),
    ];
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        for (command, push, value, rest) in cases {
            println!("{command} {push}");
            wait(waiting, &format!("{command} several 0"));
            run(other, &format!("{push} several a b c"), THREE);
            waiting.expect_reply(&array(&["several", value]));
            expect_list(other, b"several", &rest);
            run(other, "DEL several", ONE);
        }
    });
}

#[test]
fn clients_are_served_in_the_order_they_came() {
    on_connections(4, |connections| {
        let [first, second, third, other] = connections else {
            unreachable!()
        };
        wait(second, "BLPOP order 0");
        wait(first, "BLPOP order 0");
        wait(third, "BLPOP order 0");
        run(other, "RPUSH order a", ONE);
        second.expect_reply(&array(&["order", "a"]));
        first.expect_nothing_more();
        run(other, "RPUSH order b", ONE);
        first.expect_reply(&array(&["order", "b"]));
        third.expect_nothing_more();
        run(other, "RPUSH order c", ONE);
        third.expect_reply(&array(&["order", "c"]));
        run(other, "EXISTS order", ZERO);
    });
}

#[test]
fn one_push_serves_clients_at_both_ends() {
    on_connections(3, |connections| {
        let [left, right, other] = connections else {
            unreachable!()
        };
        wait(left, "BLPOP ends 0");
        wait(right, "BRPOP ends 0");
        run(other, "RPUSH ends a b c", THREE);
        left.expect_reply(&array(&["ends", "a"]));
        right.expect_reply(&array(&["ends", "c"]));
        expect_list(other, b"ends", &["b"]);
    });
}

#[test]
fn a_client_waiting_on_several_keys() {
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        wait(waiting, "BLPOP many-a many-b many-c 0");
        run(other, "RPUSH many-b 1", ONE);
        waiting.expect_reply(&array(&["many-b", "1"]));
        run(other, "RPUSH many-a 2", ONE);
        run(other, "RPUSH many-c 3", ONE);
        waiting.expect_nothing_more();
        run(other, "EXISTS many-a many-b many-c", TWO);
    });
}

#[test]
fn a_transaction_that_pushes_to_two_keys() {
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        wait(waiting, "BLPOP pair-a pair-b 0");
        run(other, "MULTI", OK);
        run(other, "RPUSH pair-b 1", QUEUED);
        run(other, "RPUSH pair-a 2", QUEUED);
        run(other, "EXEC", b"*2\r\n:1\r\n:1\r\n");
        waiting.expect_reply(&array(&["pair-a", "2"]));
        expect_list(other, b"pair-b", &["1"]);
    });
}

#[test]
fn only_a_list_wakes_a_waiting_client() {
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        wait(waiting, "BRPOP kinds 0");
        run(other, "SET kinds text", OK);
        run(other, "DEL kinds", ONE);
        run(other, "LPUSHX kinds a", ZERO);
        waiting.expect_nothing_more();
        run(other, "RPUSH kinds-source b", ONE);
        run(other, "RENAME kinds-source kinds", OK);
        waiting.expect_reply(&array(&["kinds", "b"]));
        run(other, "EXISTS kinds kinds-source", ZERO);
    });
}

#[test]
fn requests_sent_while_waiting_are_answered_afterwards() {
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        wait(waiting, "BLPOP next 0");
        wait(waiting, "PING");
        run(other, "RPUSH next a", ONE);
        waiting.expect_reply(&array(&["next", "a"]));
        waiting.expect_reply(b"+PONG\r\n");
    });
}

#[test]
fn wrong_number_of_words() {
    on_connection(|connection| {
        for name in ["blpop", "brpop"] {
            let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
            run(connection, name, error.as_bytes());
            run(connection, &format!("{name} words"), error.as_bytes());
            run(connection, "MULTI", OK);
            run(connection, &format!("{name} words"), error.as_bytes());
            run(connection, "EXEC", ABORTED);
        }
    });
}

#[test]
fn timeouts_that_are_refused() {
    let cases = [
        ("abc", NOT_A_NUMBER),
        ("1s", NOT_A_NUMBER),
        ("", NOT_A_NUMBER),
        (" 1", NOT_A_NUMBER),
        ("nan", NOT_A_NUMBER),
        ("-1", NEGATIVE),
        ("-inf", NEGATIVE),
        ("1e30", TOO_LARGE),
        ("inf", TOO_LARGE),
        ("9223372036854775807", TOO_LARGE),
    ];
    on_connection(|connection| {
        run(connection, "SET refused-text a", OK);
        run(connection, "RPUSH refused-list a", ONE);
        for command in COMMANDS {
            for (timeout, error) in cases {
                for key in ["refused", "refused-text", "refused-list"] {
                    println!("{command} {key} {timeout:?}");
                    let words = [command, key, timeout].map(str::as_bytes);
                    exchange(connection, &request(&words), error);
                }
            }
        }
        expect_list(connection, b"refused-list", &["a"]);
    });
}

#[test]
fn keys_of_a_wrong_type() {
    check(&[
        ("SET type-text a", OK),
        ("RPUSH type-list a b", TWO),
        ("BLPOP type-text 0", WRONG_TYPE),
        ("BRPOP type-text 0", WRONG_TYPE),
        ("BLPOP type-none type-text 0", WRONG_TYPE),
        ("BRPOP type-none type-text type-list 0", WRONG_TYPE),
        ("LLEN type-list", TWO),
        ("BLPOP type-list type-text 0", &array(&["type-list", "a"])),
        ("BRPOP type-list type-text 0", &array(&["type-list", "b"])),
    ]);
}

#[test]
fn no_waiting_in_a_transaction() {
    let popped = |value| array(&["inside", value]);
    on_connection(|connection| {
        for nothing in [NOTHING, NULL] {
            let replies = [
                b"*6\r\n",
                nothing,
                THREE,
                &popped("a"),
                &popped("c"),
                NOT_A_NUMBER,
                nothing,
            ];
            run(connection, "MULTI", OK);
            for line in [
                "BLPOP inside 0",
                "RPUSH inside a b c",
                "BLPOP inside-none inside 0",
                "BRPOP inside 60",
                "BLPOP inside abc",
                "BRPOP inside-none 60",
            ] {
                run(connection, line, QUEUED);
            }
            run(connection, "EXEC", &replies.concat());
            run(connection, "DEL inside", ONE);
            hello_3(connection);
        }
    });
}

#[test]
fn command_information() {
    on_connection(|connection| {
        for name in ["blpop", "brpop"] {
            connection.send(&request(&[b"COMMAND", b"INFO", name.as_bytes()]));
            let reply = read_until(connection, "end of information");
            let lines: Vec<_> = reply.lines().collect();
            assert_eq!(lines[3..5], [name, ":-3"], "{reply}");
            let flags: usize = lines[5][1..].parse().unwrap();
            assert_eq!(lines[6 + flags..][..3], [":1", ":-2", ":1"], "{reply}");
        }
    });
}
