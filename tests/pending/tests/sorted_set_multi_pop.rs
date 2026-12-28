use std::collections::{BTreeMap, BTreeSet};
use std::thread::scope;
use support::{
    Connection, MISSING, OK, array, bulk, check, expect_seconds_left, on_connection,
    on_connections, request, run,
};

type Member = (String, String);

const EMPTY: &[u8] = b"*0\r\n";
const NOTHING: &[u8] = b"*-1\r\n";
const NULL: &[u8] = b"_\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const SIZES: [usize; 4] = [5, 64, 65, 300];
const CLIENTS: usize = 8;

fn words(text: &str) -> Vec<u8> {
    array(&text.split_whitespace().collect::<Vec<_>>())
}

fn number(number: usize) -> Vec<u8> {
    format!(":{number}\r\n").into_bytes()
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

fn fill(connection: &mut Connection, key: &str, size: usize) -> Vec<Member> {
    let members: Vec<_> = (0..size)
        .map(|number| (format!("m{number:03}"), (number / 3).to_string()))
        .collect();
    let mut line = format!("ZADD {key}");
    for (member, score) in members.iter().rev() {
        line += &format!(" {score} {member}");
    }
    run(connection, &line, &number(size));
    members
}

fn popped(key: &str, members: &[Member], three: bool) -> Vec<u8> {
    let mut reply = b"*2\r\n".to_vec();
    reply.extend(bulk(key.as_bytes()));
    reply.extend(format!("*{}\r\n", members.len()).into_bytes());
    for (member, score) in members {
        reply.extend(b"*2\r\n");
        reply.extend(bulk(member.as_bytes()));
        if three {
            reply.extend(format!(",{score}\r\n").into_bytes());
        } else {
            reply.extend(bulk(score.as_bytes()));
        }
    }
    reply
}

fn pairs(text: &str) -> Vec<Member> {
    let words: Vec<_> = text.split(' ').map(String::from).collect();
    words
        .chunks(2)
        .map(|pair| (pair[0].clone(), pair[1].clone()))
        .collect()
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    line.truncate(line.len() - 2);
    String::from_utf8(line).unwrap()
}

fn read_length(connection: &mut Connection, kind: char) -> usize {
    let line = read_line(connection);
    let digits = line.strip_prefix(kind);
    let length = digits.and_then(|digits| digits.parse().ok());
    length.unwrap_or_else(|| panic!("received {line:?}"))
}

fn read_text(connection: &mut Connection) -> String {
    let line = read_line(connection);
    if let Some(score) = line.strip_prefix(',') {
        return score.into();
    }
    let length = line
        .strip_prefix('$')
        .and_then(|digits| digits.parse().ok());
    let length: usize = length.unwrap_or_else(|| panic!("received {line:?}"));
    let mut text = connection.receive_exactly(length + 2);
    text.truncate(length);
    String::from_utf8(text).unwrap()
}

fn random(connection: &mut Connection, key: &str, count: &str) -> Vec<String> {
    connection.send(&words(&format!("ZRANDMEMBER {key} {count}")));
    let length = read_length(connection, '*');
    (0..length).map(|_| read_text(connection)).collect()
}

fn random_with_scores(
    connection: &mut Connection,
    key: &str,
    count: &str,
    three: bool,
) -> Vec<Member> {
    connection.send(&words(&format!("ZRANDMEMBER {key} {count} WITHSCORES")));
    let mut length = read_length(connection, '*');
    if !three {
        assert!(length.is_multiple_of(2), "a member without a score");
        length /= 2;
    }
    (0..length)
        .map(|_| {
            if three {
                assert_eq!(read_length(connection, '*'), 2);
            }
            (read_text(connection), read_text(connection))
        })
        .collect()
}

fn check_pops(prefix: &str, three: bool) {
    on_connection(|connection| {
        if three {
            hello_3(connection);
        }
        for size in SIZES {
            for side in ["MIN", "MAX"] {
                let key = format!("{prefix}-{side}-{size}");
                let mut left = fill(connection, &key, size);
                for (count, most) in [
                    ("", 1),
                    (" COUNT 1", 1),
                    (" COUNT 2", 2),
                    (" COUNT 1000", 1000),
                ] {
                    let taken = left.len().min(most);
                    let members: Vec<_> = if side == "MIN" {
                        left.drain(..taken).collect()
                    } else {
                        left.drain(left.len() - taken..).rev().collect()
                    };
                    let line = format!("ZMPOP 1 {key} {side}{count}");
                    run(connection, &line, &popped(&key, &members, three));
                    run(connection, &format!("ZCARD {key}"), &number(left.len()));
                }
                run(connection, &format!("EXISTS {key}"), b":0\r\n");
                let nothing = if three { NULL } else { NOTHING };
                run(connection, &format!("ZMPOP 1 {key} {side}"), nothing);
                run(connection, &format!("SET {key} value NX"), OK);
            }
        }
    });
}

fn check_random(prefix: &str, three: bool) {
    on_connection(|connection| {
        if three {
            hello_3(connection);
        }
        for size in [1, 10, 64, 65, 100] {
            let key = format!("{prefix}-{size}");
            let scores: BTreeMap<_, _> = fill(connection, &key, size).into_iter().collect();
            let line = format!("ZRANDMEMBER {key}");
            for _ in 0..5 {
                connection.send(&words(&line));
                assert!(scores.contains_key(&read_text(connection)));
            }
            for count in [1, 2, size / 2 + 1, size, size + 1, 1000] {
                let expected = count.min(size);
                let count = count.to_string();
                let members = random(connection, &key, &count);
                assert_eq!(members.len(), expected);
                assert!(members.iter().all(|member| scores.contains_key(member)));
                let different: BTreeSet<_> = members.into_iter().collect();
                assert_eq!(different.len(), expected);
                let members = random_with_scores(connection, &key, &count, three);
                assert_eq!(members.len(), expected);
                assert!(
                    members
                        .iter()
                        .all(|(member, score)| scores[member] == *score)
                );
                let different: BTreeSet<_> = members.into_iter().collect();
                assert_eq!(different.len(), expected);
            }
            for count in [1, 2, size, size * 3, 1000] {
                let members = random(connection, &key, &format!("-{count}"));
                assert_eq!(members.len(), count);
                assert!(members.iter().all(|member| scores.contains_key(member)));
                let members = random_with_scores(connection, &key, &format!("-{count}"), three);
                assert_eq!(members.len(), count);
                assert!(
                    members
                        .iter()
                        .all(|(member, score)| scores[member] == *score)
                );
            }
            run(connection, &format!("{line} 0"), EMPTY);
            run(connection, &format!("{line} 0 WITHSCORES"), EMPTY);
            run(connection, &format!("ZCARD {key}"), &number(size));
        }
    });
}

#[test]
fn pops_in_resp2() {
    check_pops("mpop-two", false);
}

#[test]
fn pops_after_hello_3() {
    check_pops("mpop-three", true);
}

#[test]
fn the_first_key_that_exists_is_popped() {
    on_connection(|connection| {
        run(connection, "ZADD mpop-first-a 1 a 2 b", b":2\r\n");
        run(connection, "ZADD mpop-first-b 3 c 4 d", b":2\r\n");
        for (line, key, members) in [
            ("2 mpop-first-a mpop-first-b MIN", "mpop-first-a", "a 1"),
            ("2 mpop-first-b mpop-first-a MAX", "mpop-first-b", "d 4"),
            (
                "3 mpop-first-none mpop-first-a mpop-first-b MAX COUNT 5",
                "mpop-first-a",
                "b 2",
            ),
            (
                "3 mpop-first-a mpop-first-a mpop-first-b min count 2",
                "mpop-first-b",
                "c 3",
            ),
        ] {
            let reply = popped(key, &pairs(members), false);
            run(connection, &format!("ZMPOP {line}"), &reply);
        }
        let line = "ZMPOP 2 mpop-first-a mpop-first-b MIN";
        run(connection, line, NOTHING);
        run(connection, "EXISTS mpop-first-a mpop-first-b", b":0\r\n");
    });
}

#[test]
fn pops_of_equal_and_infinite_scores() {
    on_connection(|connection| {
        let add = "ZADD mpop-equal 1 b 1 a 1 B inf z -inf y 0.5 x";
        run(connection, add, b":6\r\n");
        for (ending, members) in [
            ("MIN COUNT 3", "y -inf x 0.5 B 1"),
            ("MAX COUNT 2", "z inf b 1"),
            ("MAX", "a 1"),
        ] {
            let reply = popped("mpop-equal", &pairs(members), false);
            let line = format!("ZMPOP 1 mpop-equal {ending}");
            run(connection, &line, &reply);
        }
    });
}

#[test]
fn pops_and_wrong_types() {
    on_connection(|connection| {
        for (make, reply) in [
            ("SET mpop-type value", OK),
            ("SADD mpop-type a", b":1\r\n"),
            ("RPUSH mpop-type a", b":1\r\n"),
            ("HSET mpop-type f v", b":1\r\n"),
        ] {
            run(connection, make, reply);
            run(connection, "ZADD mpop-type-a 1 a 2 b", b":2\r\n");
            for line in [
                "ZMPOP 1 mpop-type MIN",
                "ZMPOP 2 mpop-type mpop-type-a MAX COUNT 2",
                "ZMPOP 2 mpop-type-none mpop-type MIN",
                "ZRANDMEMBER mpop-type",
                "ZRANDMEMBER mpop-type 0",
                "ZRANDMEMBER mpop-type -2 WITHSCORES",
            ] {
                run(connection, line, WRONG_TYPE);
            }
            let line = "ZMPOP 2 mpop-type-a mpop-type MIN COUNT 2";
            let reply = popped("mpop-type-a", &pairs("a 1 b 2"), false);
            run(connection, line, &reply);
            run(connection, "DEL mpop-type", b":1\r\n");
        }
    });
}

#[test]
fn a_pop_keeps_the_expiry() {
    on_connection(|connection| {
        run(connection, "ZADD mpop-expiry 1 a 2 b", b":2\r\n");
        run(connection, "EXPIRE mpop-expiry 5000", b":1\r\n");
        let reply = popped("mpop-expiry", &pairs("a 1"), false);
        run(connection, "ZMPOP 1 mpop-expiry MIN", &reply);
        expect_seconds_left(connection, "mpop-expiry", 5000);
        let reply = popped("mpop-expiry", &pairs("b 2"), false);
        run(connection, "ZMPOP 1 mpop-expiry MIN", &reply);
        run(connection, "TTL mpop-expiry", b":-2\r\n");
    });
}

#[test]
fn many_clients_pop_each_member_once() {
    on_connections(CLIENTS, |connections| {
        let mut expected = BTreeSet::new();
        for key in ["mpop-many-a", "mpop-many-b"] {
            for (member, score) in fill(&mut connections[0], key, 300) {
                expected.insert((key.to_string(), member, score));
            }
        }
        let taken: Vec<_> = scope(|scope| {
            let clients: Vec<_> = connections
                .iter_mut()
                .enumerate()
                .map(|(client, connection)| {
                    scope.spawn(move || {
                        let side = ["MIN", "MAX"][client % 2];
                        let line = format!("ZMPOP 2 mpop-many-a mpop-many-b {side} COUNT 3");
                        let mut taken = Vec::new();
                        loop {
                            connection.send(&words(&line));
                            let start = read_line(connection);
                            if start == "*-1" {
                                return taken;
                            }
                            assert_eq!(start, "*2");
                            let key = read_text(connection);
                            for _ in 0..read_length(connection, '*') {
                                assert_eq!(read_length(connection, '*'), 2);
                                let member = read_text(connection);
                                taken.push((key.clone(), member, read_text(connection)));
                            }
                        }
                    })
                })
                .collect();
            clients
                .into_iter()
                .flat_map(|client| client.join().unwrap())
                .collect()
        });
        assert_eq!(taken.len(), expected.len());
        assert_eq!(taken.into_iter().collect::<BTreeSet<_>>(), expected);
    });
}

#[test]
fn random_members_in_resp2() {
    check_random("random-two", false);
}

#[test]
fn random_members_after_hello_3() {
    check_random("random-three", true);
}

#[test]
fn random_members_of_a_missing_key() {
    let steps = |missing| {
        [
            ("ZRANDMEMBER random-none", missing),
            ("ZRANDMEMBER random-none 0", EMPTY),
            ("ZRANDMEMBER random-none 5", EMPTY),
            ("ZRANDMEMBER random-none -5", EMPTY),
            ("ZRANDMEMBER random-none 5 WITHSCORES", EMPTY),
            ("zrandmember random-none -5 withscores", EMPTY),
            ("EXISTS random-none", b":0\r\n"),
        ]
    };
    check(&steps(MISSING));
    on_connection(|connection| {
        hello_3(connection);
        for (line, reply) in steps(NULL) {
            run(connection, line, reply);
        }
    });
}

#[test]
fn every_member_is_found_in_the_end() {
    on_connection(|connection| {
        for size in [10, 100] {
            let key = format!("random-every-{size}");
            let all: BTreeSet<_> = fill(connection, &key, size)
                .into_iter()
                .map(|(member, _)| member)
                .collect();
            let line = words(&format!("ZRANDMEMBER {key}"));
            let calls = size * 50;
            connection.send(&line.repeat(calls));
            let single = (0..calls).map(|_| read_text(connection)).collect();
            let few = (0..200)
                .flat_map(|_| random(connection, &key, &(size / 3).to_string()))
                .collect();
            let repeated = random(connection, &key, &format!("-{calls}"));
            for found in [single, few, repeated.into_iter().collect::<BTreeSet<_>>()] {
                assert_eq!(found, all);
            }
        }
    });
}
