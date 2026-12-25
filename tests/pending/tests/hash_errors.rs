use support::{MISSING, OK, check, hgetall, on_connection, run};

const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const DECREMENT_OVERFLOW: &[u8] = b"-ERR decrement would overflow\r\n";

fn check_counts(key: &str) {
    on_connection(|connection| {
        for (name, arguments) in [
            ("hset", &["", " a", " a 1 b", " a 1 b 2 c"][..]),
            ("hget", &["", " a b"]),
            ("hmget", &[""]),
            ("hgetall", &[" a"]),
            ("hdel", &[""]),
            ("hexists", &["", " a b"]),
            ("hlen", &[" a"]),
            ("hincrby", &["", " a", " a 1 2", " a x 2"]),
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
    check_counts("wrong-count");
    check(&[("EXISTS wrong-count", b":0\r\n")]);
}

#[test]
fn wrong_number_of_arguments_on_a_string() {
    check(&[("SET wrong-count-string value", OK)]);
    check_counts("wrong-count-string");
    check(&[("GET wrong-count-string", b"$5\r\nvalue\r\n")]);
}

#[test]
fn hash_commands_on_a_string() {
    check(&[
        ("SET wrong-string 5", OK),
        ("HSET wrong-string a 1", WRONG_TYPE),
        ("HSET wrong-string a 1 b 2", WRONG_TYPE),
        ("HGET wrong-string a", WRONG_TYPE),
        ("HMGET wrong-string a b", WRONG_TYPE),
        ("HGETALL wrong-string", WRONG_TYPE),
        ("HDEL wrong-string a b", WRONG_TYPE),
        ("HEXISTS wrong-string a", WRONG_TYPE),
        ("HLEN wrong-string", WRONG_TYPE),
        ("HINCRBY wrong-string a 1", WRONG_TYPE),
        ("HINCRBY wrong-string a x", NOT_A_NUMBER),
        ("GET wrong-string", b"$1\r\n5\r\n"),
    ]);
}

#[test]
fn string_commands_on_a_hash() {
    on_connection(|connection| {
        run(connection, "HSET wrong-hash a 5 b 6", b":2\r\n");
        run(connection, "SET wrong-hash-other value", OK);
        for (line, reply) in [
            ("GET wrong-hash", WRONG_TYPE),
            ("INCR wrong-hash", WRONG_TYPE),
            ("DECR wrong-hash", WRONG_TYPE),
            ("INCRBY wrong-hash 2", WRONG_TYPE),
            ("DECRBY wrong-hash 2", WRONG_TYPE),
            ("INCRBY wrong-hash x", NOT_A_NUMBER),
            ("DECRBY wrong-hash x", NOT_A_NUMBER),
            ("DECRBY wrong-hash -9223372036854775808", DECREMENT_OVERFLOW),
            (
                "MGET wrong-hash wrong-hash-other wrong-hash",
                b"*3\r\n$-1\r\n$5\r\nvalue\r\n$-1\r\n",
            ),
            ("SET wrong-hash value NX", MISSING),
        ] {
            run(connection, line, reply);
        }
        hgetall(connection, b"wrong-hash", &[("a", "5"), ("b", "6")]);
    });
}

#[test]
fn set_replaces_a_hash() {
    for (key, options) in [("wrong-set", ""), ("wrong-set-xx", " XX")] {
        check(&[
            (&format!("HSET {key} a 5"), b":1\r\n"),
            (&format!("SET {key} value{options}"), OK),
            (&format!("GET {key}"), b"$5\r\nvalue\r\n"),
            (&format!("HGET {key} a"), WRONG_TYPE),
            (&format!("DEL {key}"), b":1\r\n"),
            (&format!("HSET {key} b 6"), b":1\r\n"),
            (&format!("HGETALL {key}"), b"*2\r\n$1\r\nb\r\n$1\r\n6\r\n"),
        ]);
    }
}
