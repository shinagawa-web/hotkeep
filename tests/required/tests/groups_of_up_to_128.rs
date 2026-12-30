use support::{Connection, OK, bulk, check, exchange, on_connection, request, run};

const COUNTS: [usize; 7] = [63, 64, 65, 127, 128, 129, 130];
const SIZES: [usize; 5] = [1, 8, 20, 28, 60];

fn receive_reply(connection: &mut Connection) -> Vec<u8> {
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&reply[1..reply.len() - 2]).unwrap();
    if reply[0] == b'$' {
        let length: usize = length.parse().unwrap();
        reply.extend(connection.receive_exactly(length + 2));
    }
    reply
}

fn ask(connection: &mut Connection, words: &[&[u8]]) -> Vec<u8> {
    connection.send(&request(words));
    receive_reply(connection)
}

fn encoding(connection: &mut Connection, key: &str) -> Vec<u8> {
    ask(connection, &[b"OBJECT", b"ENCODING", key.as_bytes()])
}

fn name(number: usize) -> String {
    format!("n{number:03}")
}

fn value(number: usize, size: usize) -> String {
    format!("{number:0size$}")
}

fn number(number: usize) -> Vec<u8> {
    format!(":{number}\r\n").into_bytes()
}

fn list(words: impl IntoIterator<Item = String>) -> Vec<u8> {
    let words: Vec<_> = words.into_iter().collect();
    support::array(&words)
}

fn fill_hash(connection: &mut Connection, key: &str, count: usize, size: usize) {
    for place in 0..count {
        let line = format!("HSET {key} {} {}", name(place), value(place, size));
        run(connection, &line, b":1\r\n");
    }
}

fn fill_sorted_set(connection: &mut Connection, key: &str, count: usize) {
    for place in (0..count).rev() {
        run(
            connection,
            &format!("ZADD {key} {place} {}", name(place)),
            b":1\r\n",
        );
    }
}

fn expect_hash(connection: &mut Connection, key: &str, count: usize, size: usize) {
    run(connection, &format!("HLEN {key}"), &number(count));
    let names: Vec<_> = (0..count).map(name).collect();
    for (place, names) in names.chunks(10).enumerate() {
        let line = format!("HMGET {key} {}", names.join(" "));
        let values = (place * 10..place * 10 + names.len()).map(|place| value(place, size));
        run(connection, &line, &list(values));
    }
    run(connection, &format!("HMGET {key} none"), b"*1\r\n$-1\r\n");
}

fn expect_sorted_set(connection: &mut Connection, key: &str, count: usize) {
    let members = (0..count).flat_map(|place| [name(place), place.to_string()]);
    run(
        connection,
        &format!("ZRANGE {key} 0 -1 WITHSCORES"),
        &list(members),
    );
    let last = count - 1;
    run(
        connection,
        &format!("ZRANK {key} {}", name(last)),
        &number(last),
    );
    run(connection, &format!("ZCOUNT {key} 10 (60"), b":50\r\n");
    let line = format!("ZRANGE {key} {last} (0 BYSCORE REV LIMIT 1 2");
    run(connection, &line, &list([name(last - 1), name(last - 2)]));
}

fn copy(connection: &mut Connection, key: &str) -> [String; 2] {
    let [copied, restored] = ["copied", "restored"].map(|kind| format!("{key}-{kind}"));
    run(connection, &format!("COPY {key} {copied}"), b":1\r\n");
    let dumped = ask(connection, &[b"DUMP", key.as_bytes()]);
    let start = dumped.iter().position(|byte| *byte == b'\n').unwrap() + 1;
    let dumped = &dumped[start..dumped.len() - 2];
    let words = [b"RESTORE", restored.as_bytes(), b"0", dumped];
    exchange(connection, &request(&words), OK);
    [copied, restored]
}

fn keeps_encoding(connection: &mut Connection, key: &str, line: &str, reply: &[u8]) {
    let before = encoding(connection, key);
    run(connection, line, reply);
    assert_eq!(encoding(connection, key), before, "after {line}");
}

#[test]
fn hashes_around_the_limits() {
    on_connection(|connection| {
        for count in COUNTS {
            for size in SIZES.into_iter().filter(|size| *size > 2 || count < 100) {
                let key = format!("hash-{count}-{size}");
                let size = size.max(3);
                fill_hash(connection, &key, count, size);
                expect_hash(connection, &key, count, size);
                for other in copy(connection, &key) {
                    expect_hash(connection, &other, count, size);
                }
            }
        }
    });
}

#[test]
fn sorted_sets_around_the_limits() {
    on_connection(|connection| {
        for count in COUNTS {
            let key = format!("zset-{count}");
            fill_sorted_set(connection, &key, count);
            expect_sorted_set(connection, &key, count);
            for other in copy(connection, &key) {
                expect_sorted_set(connection, &other, count);
            }
            let stored = format!("ZUNIONSTORE {key}-stored 1 {key}");
            run(connection, &stored, &number(count));
            expect_sorted_set(connection, &format!("{key}-stored"), count);
            let stored = format!("ZRANGESTORE {key}-part {key} 0 -2");
            run(connection, &stored, &number(count - 1));
            expect_sorted_set(connection, &format!("{key}-part"), count - 1);
        }
    });
}

#[test]
fn a_group_that_shrinks_keeps_its_encoding() {
    on_connection(|connection| {
        fill_hash(connection, "shrunk-hash", 100, 8);
        fill_sorted_set(connection, "shrunk-zset", 100);
        for place in (5..100).rev() {
            let line = format!("HDEL shrunk-hash {}", name(place));
            keeps_encoding(connection, "shrunk-hash", &line, b":1\r\n");
            let line = format!("ZREM shrunk-zset {}", name(place));
            keeps_encoding(connection, "shrunk-zset", &line, b":1\r\n");
        }
        expect_hash(connection, "shrunk-hash", 5, 8);
        let members = (0..5).map(name);
        run(connection, "ZRANGE shrunk-zset 0 -1", &list(members));
        for key in ["shrunk-hash", "shrunk-zset"] {
            let before = encoding(connection, key);
            let [copied, _] = copy(connection, key);
            assert_eq!(encoding(connection, &copied), before, "{key}");
        }
    });
}

#[test]
fn a_part_of_a_sorted_set_is_small_again() {
    on_connection(|connection| {
        fill_sorted_set(connection, "whole", 100);
        run(connection, "ZRANGESTORE part whole 10 12", b":3\r\n");
        run(connection, "OBJECT ENCODING part", &bulk(b"listpack"));
        run(connection, "ZRANGE part 0 -1", &list((10..13).map(name)));
    });
}

#[test]
fn a_present_field_of_a_hash_with_128_changes_nothing() {
    on_connection(|connection| {
        fill_hash(connection, "present", 128, 8);
        let line = format!("HSET present {} other", name(127));
        keeps_encoding(connection, "present", &line, b":0\r\n");
        run(
            connection,
            &format!("HGET present {}", name(127)),
            &bulk(b"other"),
        );
        run(connection, "HLEN present", b":128\r\n");
        run(
            connection,
            &format!("HSTRLEN present {}", name(0)),
            b":8\r\n",
        );
    });
}

#[test]
fn fields_that_expire_in_a_hash_of_100() {
    on_connection(|connection| {
        fill_hash(connection, "expiring", 100, 8);
        let line = "HPEXPIREAT expiring 4000000000000 FIELDS 1 n050";
        run(connection, line, b"*1\r\n:1\r\n");
        let line = "HPEXPIRETIME expiring FIELDS 2 n050 n051";
        run(connection, line, b"*2\r\n:4000000000000\r\n:-1\r\n");
        expect_hash(connection, "expiring", 100, 8);
        run(
            connection,
            "HPERSIST expiring FIELDS 1 n050",
            b"*1\r\n:1\r\n",
        );
        expect_hash(connection, "expiring", 100, 8);
    });
}

#[test]
fn a_long_value_in_a_hash_of_100() {
    on_connection(|connection| {
        fill_hash(connection, "long", 100, 8);
        let long = "x".repeat(5000);
        run(connection, &format!("HSET long n100 {long}"), b":1\r\n");
        expect_hash(connection, "long-none", 0, 8);
        run(connection, "HGET long n100", &bulk(long.as_bytes()));
        run(connection, "HDEL long n100", b":1\r\n");
        expect_hash(connection, "long", 100, 8);
    });
}

#[test]
fn an_empty_name() {
    check(&[
        ("HSET empty a 1 b 2", b":2\r\n"),
        ("HSET empty  3", b":1\r\n"),
        (
            "HMGET empty a  c b",
            b"*4\r\n$1\r\n1\r\n$1\r\n3\r\n$-1\r\n$1\r\n2\r\n",
        ),
    ]);
}

#[test]
fn members_picked_from_200() {
    on_connection(|connection| {
        fill_sorted_set(connection, "picked", 200);
        let picked = ask(connection, &[b"ZRANDMEMBER", b"picked"]);
        assert!((0..200).any(|place| picked == bulk(name(place).as_bytes())));
        connection.send(&request(&[b"ZRANDMEMBER", b"picked", b"-1"]));
        connection.expect_reply(b"*1\r\n");
        let picked = receive_reply(connection);
        assert!((0..200).any(|place| picked == bulk(name(place).as_bytes())));
    });
}

#[test]
fn a_present_field_beside_one_that_expires_keeps_the_encoding() {
    on_connection(|connection| {
        fill_hash(connection, "timed", 10, 8);
        let line = "HPEXPIREAT timed 4000000000000 FIELDS 1 n005";
        run(connection, line, b"*1\r\n:1\r\n");
        keeps_encoding(connection, "timed", "HSET timed n006 other", b":0\r\n");
    });
}
