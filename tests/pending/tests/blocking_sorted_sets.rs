use std::time::{Duration, Instant};
use support::{
    Connection, OK, array, bulk, check, on_connection, on_connections, request, run,
    then_disconnect,
};

const NOTHING: &[u8] = b"*-1\r\n";
const NULL: &[u8] = b"_\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const KEY_COUNT: &[u8] = b"-ERR numkeys should be greater than 0\r\n";
const MEMBER_COUNT: &[u8] = b"-ERR count should be greater than 0\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR timeout is not a float or out of range\r\n";
const NEGATIVE: &[u8] = b"-ERR timeout is negative\r\n";
const TOO_LONG: &[u8] = b"-ERR timeout is out of range\r\n";

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn hello_3(connection: &mut Connection) {
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"end of hello"]));
    while read_line(connection) != "end of hello" {}
}

fn start_waiting(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').collect();
    connection.send(&array(&words));
    connection.expect_nothing_more();
}

fn score_reply(score: &str, three: bool) -> Vec<u8> {
    if three {
        format!(",{score}\r\n").into_bytes()
    } else {
        bulk(score.as_bytes())
    }
}

fn one(key: &str, member: &str, score: &str, three: bool) -> Vec<u8> {
    let mut reply = b"*3\r\n".to_vec();
    reply.extend(bulk(key.as_bytes()));
    reply.extend(bulk(member.as_bytes()));
    reply.extend(score_reply(score, three));
    reply
}

fn several(key: &str, members: &[(&str, &str)], three: bool) -> Vec<u8> {
    let mut reply = b"*2\r\n".to_vec();
    reply.extend(bulk(key.as_bytes()));
    reply.extend(format!("*{}\r\n", members.len()).into_bytes());
    for (member, score) in members {
        reply.extend(b"*2\r\n");
        reply.extend(bulk(member.as_bytes()));
        reply.extend(score_reply(score, three));
    }
    reply
}

fn check_present(key: &str, three: bool) {
    on_connection(|connection| {
        if three {
            hello_3(connection);
        }
        let mut step = |line: &str, reply: &[u8]| run(connection, &line.replace("KEY", key), reply);
        step("ZADD KEY 1 a 2.5 b 3 c 10 d inf e", b":5\r\n");
        step("BZPOPMIN KEY 0", &one(key, "a", "1", three));
        step("bzpopmax KEY 0", &one(key, "e", "inf", three));
        let reply = several(key, &[("b", "2.5")], three);
        step("BZMPOP 0 1 KEY MIN", &reply);
        let reply = several(key, &[("d", "10"), ("c", "3")], three);
        step("bzmpop 0 1 KEY max count 9", &reply);
        step("EXISTS KEY", b":0\r\n");
    });
}

fn check_timeout(key: &str, three: bool) {
    on_connection(|connection| {
        if three {
            hello_3(connection);
        }
        let reply = if three { NULL } else { NOTHING };
        for line in [
            format!("BZPOPMIN {key} 0.05"),
            format!("BZPOPMAX {key} {key}-other 0.05"),
            format!("BZMPOP 0.05 2 {key} {key}-other MIN COUNT 2"),
        ] {
            let start = Instant::now();
            run(connection, &line, reply);
            let waited = start.elapsed();
            assert!(waited >= Duration::from_millis(45), "{line}: {waited:?}");
        }
    });
}

fn check_transaction(key: &str, three: bool) {
    on_connection(|connection| {
        if three {
            hello_3(connection);
        }
        run(connection, "MULTI", OK);
        for line in [
            "BZPOPMIN KEY 0",
            "BZPOPMAX KEY 0",
            "BZMPOP 0 1 KEY MIN",
            "ZADD KEY 1 a 2 b 3 c",
            "BZPOPMIN KEY-none KEY 0",
            "BZMPOP 0 1 KEY MAX COUNT 5",
        ] {
            run(connection, &line.replace("KEY", key), QUEUED);
        }
        let missing = if three { NULL } else { NOTHING };
        let mut reply = b"*6\r\n".to_vec();
        reply.extend(missing.repeat(3));
        reply.extend(b":3\r\n");
        reply.extend(one(key, "a", "1", three));
        reply.extend(several(key, &[("c", "3"), ("b", "2")], three));
        run(connection, "EXEC", &reply);
    });
}

#[test]
fn members_present_in_resp2() {
    check_present("present-two", false);
}

#[test]
fn members_present_after_hello_3() {
    check_present("present-three", true);
}

#[test]
fn the_first_key_with_a_member_wins() {
    check(&[
        ("ZADD first-b 5 b 6 bb", b":2\r\n"),
        ("ZADD first-c 1 c 9 cc", b":2\r\n"),
        (
            "BZPOPMIN first-a first-b first-c 0",
            &one("first-b", "b", "5", false),
        ),
        (
            "BZPOPMAX first-a first-c first-b 0",
            &one("first-c", "cc", "9", false),
        ),
        (
            "BZMPOP 0 3 first-a first-b first-c MIN COUNT 5",
            &several("first-b", &[("bb", "6")], false),
        ),
        (
            "BZMPOP 0 3 first-a first-b first-c MAX",
            &several("first-c", &[("c", "1")], false),
        ),
    ]);
}

#[test]
fn zadd_of_several_members_wakes_with_the_lowest_or_highest() {
    on_connections(3, |connections| {
        let [low, high, other] = connections else {
            unreachable!()
        };
        hello_3(high);
        start_waiting(low, "BZPOPMIN wake-none wake-add 0");
        start_waiting(high, "BZPOPMAX wake-add 0");
        run(other, "ZADD wake-add 5 e 1.5 a 9 i 3 c", b":4\r\n");
        low.expect_reply(&one("wake-add", "a", "1.5", false));
        high.expect_reply(&one("wake-add", "i", "9", true));
        run(other, "ZRANGE wake-add 0 -1", &array(&["c", "e"]));
    });
}

#[test]
fn zincrby_wakes() {
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        start_waiting(waiting, "BZPOPMIN wake-incr 0");
        run(other, "ZINCRBY wake-incr 2.5 m", &bulk(b"2.5"));
        waiting.expect_reply(&one("wake-incr", "m", "2.5", false));
        run(other, "EXISTS wake-incr", b":0\r\n");
    });
}

#[test]
fn zunionstore_wakes() {
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        run(other, "ZADD union-a 1 a 2 b", b":2\r\n");
        run(other, "ZADD union-b 4 a 9 c", b":2\r\n");
        start_waiting(waiting, "BZPOPMAX union-to 0");
        run(other, "ZUNIONSTORE union-to 2 union-a union-b", b":3\r\n");
        waiting.expect_reply(&one("union-to", "c", "9", false));
        run(other, "ZRANGE union-to 0 -1", &array(&["b", "a"]));
    });
}

#[test]
fn zrangestore_wakes() {
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        run(other, "ZADD range-from 1 a 2 b 3 c", b":3\r\n");
        start_waiting(waiting, "BZMPOP 0 1 range-to MIN");
        run(other, "ZRANGESTORE range-to range-from 1 2", b":2\r\n");
        waiting.expect_reply(&several("range-to", &[("b", "2")], false));
        run(other, "ZRANGE range-to 0 -1", &array(&["c"]));
    });
}

#[test]
fn clients_are_served_in_the_order_they_came() {
    on_connections(4, |connections| {
        let (other, waiting) = connections.split_last_mut().unwrap();
        for connection in waiting.iter_mut() {
            start_waiting(connection, "BZPOPMIN order 0");
        }
        run(other, "ZADD order 7 a", b":1\r\n");
        waiting[0].expect_reply(&one("order", "a", "7", false));
        waiting[1].expect_nothing_more();
        run(other, "ZADD order 2 c 1 b", b":2\r\n");
        waiting[1].expect_reply(&one("order", "b", "1", false));
        waiting[2].expect_reply(&one("order", "c", "2", false));
        run(other, "EXISTS order", b":0\r\n");
    });
}

#[test]
fn bzmpop_wakes_with_up_to_count_members() {
    on_connections(3, |connections| {
        let [high, low, other] = connections else {
            unreachable!()
        };
        hello_3(low);
        start_waiting(high, "BZMPOP 0 2 wake-a wake-b MAX COUNT 2");
        start_waiting(low, "BZMPOP 0 2 wake-a wake-b MIN COUNT 9");
        run(other, "ZADD wake-b 1 a 2 b 3 c 4 d", b":4\r\n");
        high.expect_reply(&several("wake-b", &[("d", "4"), ("c", "3")], false));
        low.expect_reply(&several("wake-b", &[("a", "1"), ("b", "2")], true));
        run(other, "EXISTS wake-b", b":0\r\n");
    });
}

#[test]
fn a_transaction_wakes_after_its_end() {
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        start_waiting(waiting, "BZPOPMIN exec-a exec-b 0");
        run(other, "MULTI", OK);
        run(other, "ZADD exec-b 1 b", QUEUED);
        run(other, "ZADD exec-a 5 e", QUEUED);
        run(other, "ZADD exec-a 2 a", QUEUED);
        run(other, "EXEC", b"*3\r\n:1\r\n:1\r\n:1\r\n");
        waiting.expect_reply(&one("exec-a", "a", "2", false));
        run(other, "ZRANGE exec-a 0 -1", &array(&["e"]));
        run(other, "ZRANGE exec-b 0 -1", &array(&["b"]));
    });
}

#[test]
fn a_list_does_not_wake() {
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        start_waiting(waiting, "BZPOPMIN other-type 0");
        run(other, "RPUSH other-type x", b":1\r\n");
        waiting.expect_nothing_more();
        run(other, "DEL other-type", b":1\r\n");
        run(other, "ZADD other-type 1 a", b":1\r\n");
        waiting.expect_reply(&one("other-type", "a", "1", false));
    });
}

#[test]
fn the_reply_after_the_timeout_in_resp2() {
    check_timeout("timeout-two", false);
}

#[test]
fn the_reply_after_the_timeout_after_hello_3() {
    check_timeout("timeout-three", true);
}

#[test]
fn no_waiting_in_a_transaction() {
    check_transaction("multi-two", false);
    check_transaction("multi-three", true);
}

#[test]
fn errors_in_the_words() {
    on_connection(|connection| {
        for line in [
            "BZPOPMIN",
            "BZPOPMIN k",
            "BZPOPMAX k",
            "BZMPOP",
            "BZMPOP 0 1 k",
        ] {
            let name = line.split(' ').next().unwrap().to_lowercase();
            let reply = format!("-ERR wrong number of arguments for '{name}' command\r\n");
            run(connection, line, reply.as_bytes());
        }
        for (line, reply) in [
            ("BZMPOP 0 0 k MIN", KEY_COUNT),
            ("BZMPOP 0 -1 k MIN", KEY_COUNT),
            ("BZMPOP 0 x k MIN", KEY_COUNT),
            ("BZMPOP x 0 k MIN", KEY_COUNT),
            ("BZMPOP 0 2 k MIN", SYNTAX),
            ("BZMPOP 0 1 k j MIN", SYNTAX),
            ("BZMPOP 0 1 k LEFT", SYNTAX),
            ("BZMPOP 0 1 k COUNT 1", SYNTAX),
            ("BZMPOP 0 1 k MIN MAX", SYNTAX),
            ("BZMPOP 0 1 k MIN COUNT", SYNTAX),
            ("BZMPOP 0 1 k MIN COUNT 1 COUNT 2", SYNTAX),
            ("BZMPOP 0 1 k MIN COUNT 0", MEMBER_COUNT),
            ("BZMPOP 0 1 k MIN COUNT -1", MEMBER_COUNT),
            ("BZMPOP 0 1 k MIN COUNT x", MEMBER_COUNT),
        ] {
            run(connection, line, reply);
        }
    });
}

#[test]
fn errors_in_the_timeout() {
    check(&[
        ("SET timeout-string v", OK),
        ("BZPOPMIN k x", NOT_A_NUMBER),
        ("BZPOPMAX k ", NOT_A_NUMBER),
        ("BZPOPMAX k nan", NOT_A_NUMBER),
        ("BZPOPMIN timeout-string x", NOT_A_NUMBER),
        ("BZMPOP x 1 k MIN", NOT_A_NUMBER),
        ("BZPOPMIN k -1", NEGATIVE),
        ("BZPOPMAX k -0.5", NEGATIVE),
        ("BZMPOP -1 1 k MIN", NEGATIVE),
        ("BZPOPMIN k inf", TOO_LONG),
        ("BZPOPMAX k 99999999999999999999", TOO_LONG),
        ("BZMPOP 99999999999999999999 1 k MIN", TOO_LONG),
    ]);
}

#[test]
fn keys_of_another_type() {
    check(&[
        ("SET type-string v", OK),
        ("RPUSH type-list v", b":1\r\n"),
        ("ZADD type-sorted 1 a", b":1\r\n"),
        ("BZPOPMIN type-string 0", WRONG_TYPE),
        ("BZPOPMAX type-none type-list 0", WRONG_TYPE),
        ("BZPOPMIN type-string type-sorted 0", WRONG_TYPE),
        ("BZMPOP 0 2 type-none type-list MIN", WRONG_TYPE),
        (
            "BZPOPMIN type-sorted type-string 0",
            &one("type-sorted", "a", "1", false),
        ),
    ]);
}

#[test]
fn command_info_of_words_and_key_positions() {
    for (name, words, positions) in [
        ("bzpopmin", ":-3", [":1", ":-2", ":1"]),
        ("bzpopmax", ":-3", [":1", ":-2", ":1"]),
        ("bzmpop", ":-5", [":0", ":0", ":0"]),
    ] {
        then_disconnect(|connection| {
            connection.send(&request(&[b"COMMAND", b"INFO", name.as_bytes()]));
            connection.expect_reply(b"*1\r\n*10\r\n");
            connection.expect_reply(&bulk(name.as_bytes()));
            assert_eq!(read_line(connection), words, "{name}");
            let flags = read_line(connection)[1..].parse().unwrap();
            for _ in 0..flags {
                read_line(connection);
            }
            assert_eq!(positions.map(|_| read_line(connection)), positions);
        });
    }
}
