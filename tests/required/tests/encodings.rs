use std::ops::Range;

use support::{Connection, OK, bulk, on_connection, request, run};

const LONGEST: usize = 64;

fn expect(connection: &mut Connection, key: &str, name: &str) {
    println!("{key} {name}");
    let line = format!("OBJECT ENCODING {key}");
    run(connection, &line, &bulk(name.as_bytes()));
}

fn number(number: usize) -> Vec<u8> {
    format!(":{number}\r\n").into_bytes()
}

fn long(size: usize) -> String {
    "x".repeat(size)
}

fn member(place: usize, size: usize) -> String {
    format!("n{place:0>0$}", size - 1)
}

fn fill_hash(connection: &mut Connection, key: &str, count: usize, size: usize) {
    let pairs = (0..count).map(|place| format!(" {} v", member(place, size)));
    let line = format!("HSET {key}{}", pairs.collect::<String>());
    run(connection, &line, &number(count));
}

fn fill_sorted_set(connection: &mut Connection, key: &str, count: usize, size: usize) {
    let pairs = (0..count).map(|place| format!(" {place} {}", member(place, size)));
    let line = format!("ZADD {key}{}", pairs.collect::<String>());
    run(connection, &line, &number(count));
}

fn fill_set(connection: &mut Connection, key: &str, count: usize, size: usize) {
    let names = (0..count).map(|place| format!(" {}", member(place, size)));
    let line = format!("SADD {key}{}", names.collect::<String>());
    run(connection, &line, &number(count));
}

fn fill_with_numbers(connection: &mut Connection, key: &str, count: usize) {
    let numbers = (0..count).map(|place| format!(" {place}"));
    let line = format!("SADD {key}{}", numbers.collect::<String>());
    run(connection, &line, &number(count));
}

fn push(connection: &mut Connection, key: &str, value: &str, range: Range<usize>) {
    let words = [b"RPUSH", key.as_bytes(), value.as_bytes()];
    connection.send(&request(&words).repeat(range.len()));
    for count in range {
        connection.expect_reply(&number(count + 1));
    }
}

#[test]
fn strings_by_the_sizes_of_key_and_value() {
    on_connection(|connection| {
        for (size, limit) in [(3, 110), (31, 82), (32, 79), (64, 47), (100, 11)] {
            let key = format!("s{}", "k".repeat(size - 1));
            for (length, end, name) in [
                (limit, "", "embstr"),
                (limit + 1, "", "raw"),
                (limit - 8, " EX 1000", "embstr"),
                (limit - 7, " EX 1000", "raw"),
            ] {
                run(connection, &format!("DEL {key}"), &number(0));
                run(connection, &format!("SET {key} {}{end}", long(length)), OK);
                expect(connection, &key, name);
                run(connection, &format!("DEL {key}"), &number(1));
            }
        }
        let key = "k".repeat(120);
        run(connection, &format!("SET {key} a"), OK);
        expect(connection, &key, "raw");
        run(connection, &format!("SET {key} 12"), OK);
        expect(connection, &key, "int");
    });
}

#[test]
fn lists_by_their_bytes() {
    on_connection(|connection| {
        for (value, count) in [
            ("0", 4093),
            ("127", 4092),
            ("-1", 2728),
            ("4095", 2728),
            ("4096", 2046),
            ("32768", 1637),
            ("8388608", 1364),
            ("2147483648", 818),
            ("x", 2729),
            (&long(63), 125),
            (&long(64), 122),
            (&long(125), 63),
            (&long(126), 62),
            (&long(500), 16),
            (&long(4096), 1),
            (&long(8185), 1),
        ] {
            let key = format!("list-{}-{count}", value.len());
            push(connection, &key, value, 0..count);
            expect(connection, &key, "listpack");
            push(connection, &key, value, count..count + 1);
            expect(connection, &key, "quicklist");
        }
        push(connection, "list-long", &long(8186), 0..1);
        expect(connection, "list-long", "quicklist");
        push(connection, "list-many", "x", 0..5000);
        expect(connection, "list-many", "quicklist");
    });
}

#[test]
fn hashes_by_count_and_sizes() {
    on_connection(|connection| {
        for (count, size, name) in [
            (1, LONGEST, "listpack"),
            (1, LONGEST + 1, "hashtable"),
            (128, 8, "listpack"),
            (129, 8, "listpack"),
            (200, LONGEST, "listpack"),
            (200, LONGEST + 1, "hashtable"),
            (512, 8, "listpack"),
            (513, 8, "hashtable"),
        ] {
            let key = format!("hash-{count}-{size}");
            fill_hash(connection, &key, count, size);
            expect(connection, &key, name);
            let line = format!(
                "HPEXPIREAT {key} 4000000000000 FIELDS 1 {}",
                member(0, size)
            );
            run(connection, &line, b"*1\r\n:1\r\n");
            expect(connection, &key, name);
        }
    });
}

#[test]
fn a_long_value_makes_a_hash_large() {
    on_connection(|connection| {
        for count in [1, 200] {
            let key = format!("valued-{count}");
            fill_hash(connection, &key, count, 8);
            for (size, name) in [(LONGEST, "listpack"), (LONGEST + 1, "hashtable")] {
                let line = format!("HSET {key} {} {}", member(0, 8), long(size));
                run(connection, &line, b":0\r\n");
                expect(connection, &key, name);
            }
        }
    });
}

#[test]
fn groups_that_were_large_stay_large() {
    on_connection(|connection| {
        fill_hash(connection, "shrunk-hash", 513, 8);
        fill_set(connection, "shrunk-set", 129, 8);
        fill_sorted_set(connection, "shrunk-zset", 129, 8);
        for place in 5..513 {
            let line = format!("HDEL shrunk-hash {}", member(place, 8));
            run(connection, &line, b":1\r\n");
        }
        for place in 5..129 {
            let line = format!("SREM shrunk-set {}", member(place, 8));
            run(connection, &line, b":1\r\n");
            let line = format!("ZREM shrunk-zset {}", member(place, 8));
            run(connection, &line, b":1\r\n");
        }
        for (key, name) in [
            ("shrunk-hash", "hashtable"),
            ("shrunk-set", "hashtable"),
            ("shrunk-zset", "btree"),
        ] {
            expect(connection, key, name);
            run(connection, &format!("COPY {key} {key}-copy"), b":1\r\n");
            expect(connection, &format!("{key}-copy"), name);
        }
    });
}

#[test]
fn sorted_sets_by_count_and_sizes() {
    on_connection(|connection| {
        for (count, size, name) in [
            (1, LONGEST, "listpack"),
            (1, LONGEST + 1, "btree"),
            (1, 200, "btree"),
            (65, 8, "listpack"),
            (128, 8, "listpack"),
            (129, 8, "btree"),
            (128, LONGEST, "listpack"),
            (128, LONGEST + 1, "btree"),
        ] {
            let key = format!("zset-{count}-{size}");
            fill_sorted_set(connection, &key, count, size);
            expect(connection, &key, name);
            let line = format!("ZUNIONSTORE {key}-stored 1 {key}");
            run(connection, &line, &number(count));
            expect(connection, &format!("{key}-stored"), name);
        }
    });
}

#[test]
fn sets_by_count_and_sizes() {
    on_connection(|connection| {
        for (count, size, name) in [
            (1, LONGEST, "listpack"),
            (1, LONGEST + 1, "hashtable"),
            (1, 200, "hashtable"),
            (128, 8, "listpack"),
            (129, 8, "hashtable"),
            (128, LONGEST, "listpack"),
        ] {
            let key = format!("set-{count}-{size}");
            fill_set(connection, &key, count, size);
            expect(connection, &key, name);
        }
    });
}

#[test]
fn sets_of_whole_numbers() {
    on_connection(|connection| {
        for (count, name, mixed) in [
            (1, "intset", "listpack"),
            (127, "intset", "listpack"),
            (128, "intset", "hashtable"),
            (512, "intset", "hashtable"),
            (513, "hashtable", "hashtable"),
        ] {
            let key = format!("whole-{count}");
            fill_with_numbers(connection, &key, count);
            expect(connection, &key, name);
            run(connection, &format!("SADD {key} a"), b":1\r\n");
            expect(connection, &key, mixed);
        }
        let line = "SADD whole-wide 1 2 9223372036854775807";
        run(connection, line, b":3\r\n");
        expect(connection, "whole-wide", "intset");
    });
}
