use support::{
    Connection, MISSING, OK, bulk, check, exchange, expect_seconds_left, hgetall, on_connection,
    request, run,
};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const HMSET_COUNT: &[u8] = b"-ERR wrong number of arguments for 'hmset' command\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";

fn expect_in_any_order(connection: &mut Connection, words: &[&str]) {
    connection.expect_reply(format!("*{}\r\n", words.len()).as_bytes());
    let mut expected: Vec<_> = words.iter().map(|word| bulk(word.as_bytes())).collect();
    let length = expected[0].len();
    assert!(expected.iter().all(|word| word.len() == length));
    let mut received: Vec<_> = words
        .iter()
        .map(|_| connection.receive_exactly(length))
        .collect();
    expected.sort();
    received.sort();
    assert!(
        expected == received,
        "expected {words:?} in any order, received \"{}\"",
        received.concat().escape_ascii()
    );
}

fn run_in_any_order(connection: &mut Connection, line: &str, words: &[&str]) {
    let arguments: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&arguments));
    expect_in_any_order(connection, words);
}

fn hello_3(connection: &mut Connection) {
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"after-hello"]));
    let mut reply = Vec::new();
    while !reply.ends_with(b"$11\r\nafter-hello\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    assert!(reply.starts_with(b"%"), "\"{}\"", reply.escape_ascii());
}

#[test]
fn hmset_adds_and_replaces() {
    on_connection(|connection| {
        run(connection, "HMSET more-hmset a 1", OK);
        run(connection, "HMSET more-hmset b 2 c 3", OK);
        run(connection, "hmset more-hmset a 4 d 5", OK);
        let fields = [("a", "4"), ("b", "2"), ("c", "3"), ("d", "5")];
        hgetall(connection, b"more-hmset", &fields);
        run(connection, "HMSET more-hmset a 4", OK);
        run(connection, "HLEN more-hmset", b":4\r\n");
    });
}

#[test]
fn hmset_with_a_field_named_twice() {
    on_connection(|connection| {
        run(connection, "HMSET more-twice a 1 b 2 a 3", OK);
        hgetall(connection, b"more-twice", &[("a", "3"), ("b", "2")]);
    });
}

#[test]
fn hsetnx() {
    check(&[
        ("HSETNX more-hsetnx a 1", b":1\r\n"),
        ("HSETNX more-hsetnx a 2", b":0\r\n"),
        ("HGET more-hsetnx a", b"$1\r\n1\r\n"),
        ("hsetnx more-hsetnx b 3", b":1\r\n"),
        ("HGET more-hsetnx b", b"$1\r\n3\r\n"),
        ("HLEN more-hsetnx", b":2\r\n"),
        ("HDEL more-hsetnx a", b":1\r\n"),
        ("HSETNX more-hsetnx a 4", b":1\r\n"),
        ("HGET more-hsetnx a", b"$1\r\n4\r\n"),
    ]);
}

#[test]
fn changes_keep_the_expiry() {
    on_connection(|connection| {
        run(connection, "HMSET more-ttl a 1", OK);
        run(connection, "TTL more-ttl", b":-1\r\n");
        run(connection, "EXPIRE more-ttl 5000", b":1\r\n");
        run(connection, "HMSET more-ttl a 2 b 3", OK);
        expect_seconds_left(connection, "more-ttl", 5000);
        run(connection, "HSETNX more-ttl a 4", b":0\r\n");
        run(connection, "HSETNX more-ttl c 4", b":1\r\n");
        expect_seconds_left(connection, "more-ttl", 5000);
    });
}

#[test]
fn hkeys_and_hvals_of_a_missing_key() {
    on_connection(|connection| {
        for _ in 0..2 {
            run(connection, "HKEYS more-missing", b"*0\r\n");
            run(connection, "HVALS more-missing", b"*0\r\n");
            run(connection, "EXISTS more-missing", b":0\r\n");
            hello_3(connection);
        }
    });
}

#[test]
fn hkeys_and_hvals_of_several_fields() {
    on_connection(|connection| {
        run(connection, "HMSET more-several a 10 b 20 c 10", OK);
        run_in_any_order(connection, "HKEYS more-several", &["a", "b", "c"]);
        run_in_any_order(connection, "HVALS more-several", &["10", "20", "10"]);
        hello_3(connection);
        run_in_any_order(connection, "hkeys more-several", &["a", "b", "c"]);
        run_in_any_order(connection, "hvals more-several", &["10", "20", "10"]);
        run(connection, "HDEL more-several a b", b":2\r\n");
        run(connection, "HKEYS more-several", b"*1\r\n$1\r\nc\r\n");
        run(connection, "HVALS more-several", b"*1\r\n$2\r\n10\r\n");
    });
}

#[test]
fn hmset_and_hsetnx_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        run(connection, "HMSET more-resp3 a 1", OK);
        run(connection, "HSETNX more-resp3 a 2", b":0\r\n");
        run(connection, "HSETNX more-resp3 b 2", b":1\r\n");
    });
}

fn check_counts(key: &str) {
    on_connection(|connection| {
        for (name, arguments) in [
            ("hmset", &["", " a", " a 1 b", " a 1 b 2 c"][..]),
            ("hsetnx", &["", " a", " a 1 b", " a 1 b 2"]),
            ("hkeys", &[" a"]),
            ("hvals", &[" a"]),
        ] {
            let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
            run(connection, name, error.as_bytes());
            for arguments in arguments {
                let line = format!("{} {key}{arguments}", name.to_uppercase());
                run(connection, &line, error.as_bytes());
            }
        }
    });
}

#[test]
fn wrong_number_of_arguments() {
    check_counts("more-count");
    check(&[("EXISTS more-count", b":0\r\n")]);
}

#[test]
fn wrong_number_of_arguments_on_a_string() {
    check(&[("SET more-count-string value", OK)]);
    check_counts("more-count-string");
    check(&[("GET more-count-string", b"$5\r\nvalue\r\n")]);
}

#[test]
fn on_a_string() {
    check(&[
        ("SET more-string value", OK),
        ("HMSET more-string a 1", WRONG_TYPE),
        ("HMSET more-string a 1 b 2", WRONG_TYPE),
        ("HSETNX more-string a 1", WRONG_TYPE),
        ("HKEYS more-string", WRONG_TYPE),
        ("HVALS more-string", WRONG_TYPE),
        ("GET more-string", b"$5\r\nvalue\r\n"),
    ]);
}

#[test]
fn inside_a_transaction() {
    on_connection(|connection| {
        run(connection, "SET more-inside-string value", OK);
        run(connection, "MULTI", OK);
        for line in [
            "HMSET more-inside a 1 b 2",
            "HSETNX more-inside a 3",
            "HSETNX more-inside c 3",
            "HMSET more-inside-string a 1",
            "HKEYS more-inside",
            "HVALS more-inside",
            "HKEYS more-inside-string",
        ] {
            run(connection, line, QUEUED);
        }
        run(connection, "EXEC", b"*7\r\n");
        for reply in [OK, b":0\r\n", b":1\r\n", WRONG_TYPE] {
            connection.expect_reply(reply);
        }
        expect_in_any_order(connection, &["a", "b", "c"]);
        expect_in_any_order(connection, &["1", "2", "3"]);
        connection.expect_reply(WRONG_TYPE);
    });
}

#[test]
fn wrong_number_of_arguments_inside_a_transaction() {
    for (name, arguments) in [
        ("hmset", " more-aborted a"),
        ("hsetnx", " more-aborted a"),
        ("hkeys", ""),
        ("hvals", ""),
    ] {
        let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
        check(&[
            ("MULTI", OK),
            ("HMSET more-aborted a 1", QUEUED),
            (&format!("{name}{arguments}"), error.as_bytes()),
            ("EXEC", ABORTED),
            ("EXISTS more-aborted", b":0\r\n"),
        ]);
    }
}

#[test]
fn hmset_with_a_field_without_value_inside_a_transaction() {
    let replies = [b"*2\r\n", HMSET_COUNT, OK].concat();
    check(&[
        ("MULTI", OK),
        ("HMSET more-odd a 1 b", QUEUED),
        ("HMSET more-odd c 1", QUEUED),
        ("EXEC", &replies),
        ("HGETALL more-odd", b"*2\r\n$1\r\nc\r\n$1\r\n1\r\n"),
    ]);
}

#[test]
fn empty_names_and_values() {
    on_connection(|connection| {
        exchange(connection, &request(&[b"HMSET", b"", b"", b""]), OK);
        let again = request(&[b"HSETNX", b"", b"", b"1"]);
        exchange(connection, &again, b":0\r\n");
        for name in [b"HKEYS", b"HVALS"] {
            exchange(connection, &request(&[name, b""]), b"*1\r\n$0\r\n\r\n");
        }
        exchange(connection, &request(&[b"HDEL", b"", b""]), b":1\r\n");
        exchange(connection, &again, b":1\r\n");
        exchange(connection, &request(&[b"HGET", b"", b""]), &bulk(b"1"));
    });
}

#[test]
fn binary_names_and_values() {
    let every: Vec<u8> = (0..=255).collect();
    let reversed: Vec<u8> = (0..=255).rev().collect();
    let one = |bytes| [b"*1\r\n".to_vec(), bulk(bytes)].concat();
    on_connection(|connection| {
        exchange(connection, &request(&[b"HGET", &every, &every]), MISSING);
        let set = request(&[b"HMSET", &every, &every, &reversed]);
        exchange(connection, &set, OK);
        exchange(connection, &request(&[b"HKEYS", &every]), &one(&every));
        exchange(connection, &request(&[b"HVALS", &every]), &one(&reversed));
        let set = request(&[b"HSETNX", &reversed, b"a\0b", b"\r\n"]);
        exchange(connection, &set, b":1\r\n");
        let set = request(&[b"HSETNX", &reversed, b"a\0c", b"\0"]);
        exchange(connection, &set, b":1\r\n");
        let fields: [(&[u8], &[u8]); 2] = [(b"a\0b", b"\r\n"), (b"a\0c", b"\0")];
        hgetall(connection, &reversed, &fields);
    });
}
