use std::ops::Range;
use support::{
    Connection, OK, check, exchange, expect_seconds_left, key, on_connection, on_connections,
    request, run,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const TWO: &[u8] = b":2\r\n";
const THREE: &[u8] = b":3\r\n";
const FOUR: &[u8] = b":4\r\n";
const FIVE: &[u8] = b":5\r\n";
const NO_EXPIRY: &[u8] = b":-1\r\n";
const TEXT: &[u8] = b"+string\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const NOT_RUN: &[u8] = b"*-1\r\n";
const RUN: &[u8] = b"*1\r\n+PONG\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const NOT_VALID: &[u8] = b"-WRONGTYPE Key is not a valid HyperLogLog string value.\r\n";
const BATCH: usize = 500;

fn add_many(connection: &mut Connection, target: &str, numbers: Range<usize>) -> Vec<u8> {
    let mut requests = Vec::new();
    let mut length = 0;
    for start in numbers.clone().step_by(BATCH) {
        let elements: Vec<_> = (start..numbers.end.min(start + BATCH))
            .map(|number| key("element", number))
            .collect();
        let mut words: Vec<&[u8]> = vec![b"PFADD", target.as_bytes()];
        words.extend(elements.iter().map(Vec::as_slice));
        requests.extend(request(&words));
        length += ZERO.len();
    }
    connection.send(&requests);
    connection.receive_exactly(length)
}

fn count(connection: &mut Connection, keys: &str) -> usize {
    let words: Vec<_> = keys.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&[&[b"PFCOUNT".as_slice()], &words[..]].concat()));
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let reply = String::from_utf8(reply).unwrap();
    let number = reply.trim_end().strip_prefix(':');
    number
        .and_then(|number| number.parse().ok())
        .unwrap_or_else(|| panic!("PFCOUNT {keys} was answered {reply:?}"))
}

fn expect_about(count: usize, truth: usize) {
    assert!(
        count.abs_diff(truth) * 100 <= truth * 3,
        "expected {truth} within 3 percent, received {count}"
    );
}

#[test]
fn pfadd_tells_whether_something_changed() {
    check(&[
        ("PFADD add a b", ONE),
        ("PFADD add a", ZERO),
        ("PFADD add b a b", ZERO),
        ("PFADD add a c", ONE),
        ("PFADD add", ZERO),
        ("PFCOUNT add", THREE),
        ("PFADD add-none", ONE),
        ("PFADD add-none", ZERO),
        ("EXISTS add-none", ONE),
        ("PFCOUNT add-none", ZERO),
        ("TYPE add-none", TEXT),
    ]);
}

#[test]
fn pfcount_of_one_and_several_keys() {
    check(&[
        ("PFADD count-a a b", ONE),
        ("PFADD count-b b c", ONE),
        ("PFCOUNT count-a", TWO),
        ("PFCOUNT count-a count-b", THREE),
        ("PFCOUNT count-a count-a", TWO),
        ("PFCOUNT count-none count-a count-none", TWO),
        ("PFCOUNT count-none", ZERO),
        ("PFCOUNT count-none count-none-either", ZERO),
        ("EXISTS count-none", ZERO),
        ("PFCOUNT count-a", TWO),
        ("PFCOUNT count-b", TWO),
    ]);
}

#[test]
fn pfmerge_into_new_and_present_targets() {
    check(&[
        ("PFADD merge-a a b", ONE),
        ("PFADD merge-b b c", ONE),
        ("PFMERGE merge merge-a merge-b", OK),
        ("PFCOUNT merge", THREE),
        ("TYPE merge", TEXT),
        ("PFADD merge-c d", ONE),
        ("PFMERGE merge merge-c", OK),
        ("PFCOUNT merge", FOUR),
        ("PFADD merge a b c d", ZERO),
        ("PFMERGE merge-a merge-b merge-a", OK),
        ("PFCOUNT merge-a", THREE),
        ("PFCOUNT merge-b", TWO),
    ]);
}

#[test]
fn pfmerge_without_present_sources() {
    check(&[
        ("PFMERGE alone", OK),
        ("EXISTS alone", ONE),
        ("PFCOUNT alone", ZERO),
        ("PFMERGE alone-new alone-none alone-none-either", OK),
        ("EXISTS alone-new", ONE),
        ("EXISTS alone-none", ZERO),
        ("PFCOUNT alone-new", ZERO),
        ("PFADD alone a b", ONE),
        ("PFMERGE alone", OK),
        ("PFMERGE alone alone-none", OK),
        ("PFCOUNT alone", TWO),
    ]);
}

#[test]
fn small_counts_are_exact() {
    on_connection(|connection| {
        for number in 1..=10 {
            run(connection, &format!("PFADD small member-{number}"), ONE);
            let reply = format!(":{number}\r\n");
            run(connection, "PFCOUNT small", reply.as_bytes());
        }
    });
}

#[test]
fn large_counts_are_close_and_stay() {
    on_connection(|connection| {
        for size in [1_000, 100_000] {
            let name = format!("large-{size}");
            add_many(connection, &name, 0..size);
            let first = count(connection, &name);
            expect_about(first, size);
            let replies = add_many(connection, &name, 0..size);
            assert!(replies == ZERO.repeat(size.div_ceil(BATCH)));
            assert_eq!(count(connection, &name), first);
        }
    });
}

#[test]
fn merge_counts_like_all_elements_together() {
    on_connection(|connection| {
        add_many(connection, "together", 0..20_000);
        add_many(connection, "together-a", 0..12_000);
        add_many(connection, "together-b", 8_000..19_500);
        add_many(connection, "together-c", 19_500..20_000);
        let all = count(connection, "together");
        expect_about(all, 20_000);
        assert_eq!(count(connection, "together-a together-b together-c"), all);
        let merge = "PFMERGE together-new together-a together-b together-c";
        run(connection, merge, OK);
        assert_eq!(count(connection, "together-new"), all);
        let replies = add_many(connection, "together-new", 0..20_000);
        assert!(replies == ZERO.repeat(20_000 / BATCH));
    });
}

#[test]
fn binary_and_empty_elements() {
    on_connection(|connection| {
        let long = vec![b'x'; 100_000];
        let elements: [&[u8]; 6] = [b"", b"\0", b"\0\0", b"\r\n", b"\xff\xfe\x80", &long];
        for (index, element) in elements.iter().enumerate() {
            let add = request(&[b"PFADD", b"binary \0\xff", element]);
            exchange(connection, &add, ONE);
            exchange(connection, &add, ZERO);
            let reply = format!(":{}\r\n", index + 1);
            let count = request(&[b"PFCOUNT", b"binary \0\xff"]);
            exchange(connection, &count, reply.as_bytes());
        }
    });
}

#[test]
fn expiry_of_the_target_is_kept() {
    on_connection(|connection| {
        run(connection, "PFADD expiry a", ONE);
        run(connection, "PFADD expiry-b b", ONE);
        run(connection, "EXPIRE expiry 5000", ONE);
        run(connection, "PFADD expiry c", ONE);
        expect_seconds_left(connection, "expiry", 5000);
        run(connection, "PFMERGE expiry expiry-b", OK);
        expect_seconds_left(connection, "expiry", 5000);
        run(connection, "PFCOUNT expiry", THREE);
        expect_seconds_left(connection, "expiry", 5000);
        run(connection, "PFMERGE expiry-new expiry", OK);
        run(connection, "TTL expiry-new", NO_EXPIRY);
        run(connection, "PFMERGE expiry-b expiry", OK);
        run(connection, "TTL expiry-b", NO_EXPIRY);
    });
}

#[test]
fn watched_keys() {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        run(other, "PFADD watched a", ONE);
        run(other, "PFADD watched-a a", ONE);
        run(other, "RPUSH watched-list a", ONE);
        for (key, line, reply, changes) in [
            ("watched", "PFADD watched a", ZERO, false),
            ("watched", "PFADD watched", ZERO, false),
            ("watched", "PFADD watched b", ONE, true),
            ("watched-new", "PFADD watched-new", ONE, true),
            ("watched-new", "PFADD watched-new", ZERO, false),
            ("watched", "PFMERGE watched watched-a", OK, true),
            ("watched", "PFMERGE watched", OK, true),
            ("watched-a", "PFMERGE watched watched-a", OK, false),
            ("watched", "PFMERGE watched watched-list", WRONG_TYPE, false),
            ("watched", "PFCOUNT watched watched-a", TWO, false),
        ] {
            println!("{line}");
            run(watcher, &format!("WATCH {key}"), OK);
            run(other, line, reply);
            run(watcher, "MULTI", OK);
            run(watcher, "PING", QUEUED);
            run(watcher, "EXEC", if changes { NOT_RUN } else { RUN });
        }
    });
}

#[test]
fn inside_multi() {
    check(&[
        ("RPUSH multi-list a", ONE),
        ("MULTI", OK),
        ("PFADD multi a b", QUEUED),
        ("PFADD multi a", QUEUED),
        ("PFMERGE multi-new multi", QUEUED),
        ("PFADD multi-list a", QUEUED),
        ("PFCOUNT multi multi-new", QUEUED),
        (
            "EXEC",
            &[b"*5\r\n", ONE, ZERO, OK, WRONG_TYPE, TWO].concat(),
        ),
        ("PFCOUNT multi-new", TWO),
    ]);
}

#[test]
fn copied_and_renamed() {
    check(&[
        ("PFADD moved a b c", ONE),
        ("COPY moved moved-copy", ONE),
        ("PFCOUNT moved-copy", THREE),
        ("PFADD moved-copy a b c", ZERO),
        ("PFADD moved-copy d", ONE),
        ("PFCOUNT moved", THREE),
        ("RENAME moved-copy moved-renamed", OK),
        ("PFCOUNT moved-copy", ZERO),
        ("PFCOUNT moved-renamed", FOUR),
        ("PFADD moved-renamed e", ONE),
        ("PFCOUNT moved moved-renamed", FIVE),
    ]);
}

#[test]
fn wrong_type_changes_nothing() {
    on_connection(|connection| {
        run(connection, "PFADD wrong a b", ONE);
        run(connection, "RPUSH wrong-list a", ONE);
        run(connection, "SET wrong-text text", OK);
        run(connection, "SET wrong-empty ", OK);
        for (key, error) in [
            ("wrong-list", WRONG_TYPE),
            ("wrong-text", NOT_VALID),
            ("wrong-empty", NOT_VALID),
        ] {
            for line in [
                format!("PFADD {key} a"),
                format!("PFADD {key}"),
                format!("PFCOUNT {key}"),
                format!("PFCOUNT wrong-none wrong {key}"),
                format!("PFMERGE {key}"),
                format!("PFMERGE {key} wrong"),
                format!("PFMERGE wrong-new wrong {key}"),
                format!("PFMERGE wrong wrong-none {key}"),
            ] {
                println!("{line}");
                run(connection, &line, error);
            }
        }
        run(connection, "EXISTS wrong-new wrong-none", ZERO);
        run(connection, "PFCOUNT wrong", TWO);
        run(connection, "LLEN wrong-list", ONE);
        run(connection, "GET wrong-text", b"$4\r\ntext\r\n");
        run(connection, "GET wrong-empty", b"$0\r\n\r\n");
    });
}

#[test]
fn number_of_words() {
    on_connection(|connection| {
        for name in ["pfadd", "pfcount", "pfmerge"] {
            let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
            run(connection, name, error.as_bytes());
        }
    });
}

#[test]
fn command_info() {
    on_connection(|connection| {
        for (name, words, positions) in [
            ("pfadd", ":-2", [":1", ":1", ":1"]),
            ("pfcount", ":-2", [":1", ":-1", ":1"]),
            ("pfmerge", ":-2", [":1", ":-1", ":1"]),
        ] {
            connection.send(&request(&[b"COMMAND", b"INFO", name.as_bytes()]));
            connection.send(&request(&[b"PING"]));
            let mut reply = Vec::new();
            while !reply.ends_with(b"+PONG\r\n") {
                reply.extend(connection.receive_exactly(1));
            }
            let reply = String::from_utf8(reply).unwrap();
            let lines: Vec<_> = reply.lines().collect();
            assert_eq!(lines[0], "*1");
            assert_eq!(lines[3..5], [name, words]);
            let flags: usize = lines[5].trim_start_matches('*').parse().unwrap();
            assert_eq!(lines[6 + flags..][..3], positions);
        }
    });
}
