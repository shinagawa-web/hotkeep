use support::{Connection, MISSING, OK, array, check, expect_list, hgetall, on_connection, run};

const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const NOT_A_COUNT: &[u8] = b"-ERR value is out of range, must be positive\r\n";
const DECREMENT_OVERFLOW: &[u8] = b"-ERR decrement would overflow\r\n";

fn check_counts(key: &str) {
    on_connection(|connection| {
        for (name, arguments) in [
            ("lpush", &[""][..]),
            ("rpush", &[""]),
            ("lpop", &[" 1 2", " x 2"]),
            ("rpop", &[" 1 2", " x 2"]),
            ("llen", &[" a"]),
            ("lrange", &["", " 0", " x", " 0 1 2", " x 1 2"]),
            ("lindex", &["", " 0 1", " x 1"]),
            ("ltrim", &["", " 0", " x", " 0 1 2", " x 1 2"]),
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

fn check_list_commands(connection: &mut Connection, key: &str) {
    for (command, reply) in [
        ("LPUSH KEY a", WRONG_TYPE),
        ("LPUSH KEY a b", WRONG_TYPE),
        ("RPUSH KEY a", WRONG_TYPE),
        ("RPUSH KEY a b", WRONG_TYPE),
        ("LPOP KEY", WRONG_TYPE),
        ("LPOP KEY 0", WRONG_TYPE),
        ("LPOP KEY 1", WRONG_TYPE),
        ("LPOP KEY -1", NOT_A_COUNT),
        ("LPOP KEY x", NOT_A_COUNT),
        ("RPOP KEY", WRONG_TYPE),
        ("RPOP KEY 0", WRONG_TYPE),
        ("RPOP KEY 1", WRONG_TYPE),
        ("RPOP KEY -1", NOT_A_COUNT),
        ("RPOP KEY x", NOT_A_COUNT),
        ("LLEN KEY", WRONG_TYPE),
        ("LRANGE KEY 0 -1", WRONG_TYPE),
        ("LRANGE KEY 1 0", WRONG_TYPE),
        ("LRANGE KEY x 1", NOT_A_NUMBER),
        ("LRANGE KEY 0 x", NOT_A_NUMBER),
        ("LINDEX KEY 0", WRONG_TYPE),
        ("LINDEX KEY x", WRONG_TYPE),
        ("LTRIM KEY 0 -1", WRONG_TYPE),
        ("LTRIM KEY 1 0", WRONG_TYPE),
        ("LTRIM KEY x 1", NOT_A_NUMBER),
        ("LTRIM KEY 0 x", NOT_A_NUMBER),
    ] {
        run(connection, &command.replace("KEY", key), reply);
    }
}

#[test]
fn wrong_number_of_arguments() {
    check_counts("wrong-count");
    check(&[("EXISTS wrong-count", b":0\r\n")]);
}

#[test]
fn wrong_number_of_arguments_on_a_list() {
    check(&[("RPUSH wrong-count-list a b", b":2\r\n")]);
    check_counts("wrong-count-list");
    check(&[("LRANGE wrong-count-list 0 -1", &array(&["a", "b"]))]);
}

#[test]
fn wrong_number_of_arguments_on_a_string() {
    check(&[("SET wrong-count-string value", OK)]);
    check_counts("wrong-count-string");
    check(&[("GET wrong-count-string", b"$5\r\nvalue\r\n")]);
}

#[test]
fn positions_that_are_no_numbers_on_a_missing_key() {
    check(&[
        ("LRANGE wrong-missing x 1", NOT_A_NUMBER),
        ("LRANGE wrong-missing 0 x", NOT_A_NUMBER),
        ("LTRIM wrong-missing x 1", NOT_A_NUMBER),
        ("LTRIM wrong-missing 0 x", NOT_A_NUMBER),
        ("LINDEX wrong-missing x", MISSING),
        ("LPOP wrong-missing x", NOT_A_COUNT),
        ("RPOP wrong-missing -1", NOT_A_COUNT),
        ("EXISTS wrong-missing", b":0\r\n"),
    ]);
}

#[test]
fn list_commands_on_a_string() {
    on_connection(|connection| {
        run(connection, "SET wrong-string 5", OK);
        check_list_commands(connection, "wrong-string");
        run(connection, "GET wrong-string", b"$1\r\n5\r\n");
    });
}

#[test]
fn list_commands_on_a_hash() {
    on_connection(|connection| {
        run(connection, "HSET wrong-hash 0 5 b 6", b":2\r\n");
        check_list_commands(connection, "wrong-hash");
        hgetall(connection, b"wrong-hash", &[("0", "5"), ("b", "6")]);
    });
}

#[test]
fn string_commands_on_a_list() {
    on_connection(|connection| {
        run(connection, "RPUSH wrong-list 5 6", b":2\r\n");
        run(connection, "SET wrong-list-other value", OK);
        for (line, reply) in [
            ("GET wrong-list", WRONG_TYPE),
            ("INCR wrong-list", WRONG_TYPE),
            ("DECR wrong-list", WRONG_TYPE),
            ("INCRBY wrong-list 2", WRONG_TYPE),
            ("DECRBY wrong-list 2", WRONG_TYPE),
            ("INCRBY wrong-list x", NOT_A_NUMBER),
            ("DECRBY wrong-list x", NOT_A_NUMBER),
            ("DECRBY wrong-list -9223372036854775808", DECREMENT_OVERFLOW),
            (
                "MGET wrong-list wrong-list-other wrong-list",
                b"*3\r\n$-1\r\n$5\r\nvalue\r\n$-1\r\n",
            ),
            ("SET wrong-list value NX", MISSING),
        ] {
            run(connection, line, reply);
        }
        expect_list(connection, b"wrong-list", &["5", "6"]);
    });
}

#[test]
fn hash_commands_on_a_list() {
    on_connection(|connection| {
        run(connection, "RPUSH wrong-list-hash a 5", b":2\r\n");
        for (line, reply) in [
            ("HSET wrong-list-hash a 1", WRONG_TYPE),
            ("HSET wrong-list-hash a 1 b 2", WRONG_TYPE),
            ("HMSET wrong-list-hash a 1", WRONG_TYPE),
            ("HSETNX wrong-list-hash a 1", WRONG_TYPE),
            ("HGET wrong-list-hash a", WRONG_TYPE),
            ("HMGET wrong-list-hash a b", WRONG_TYPE),
            ("HGETALL wrong-list-hash", WRONG_TYPE),
            ("HKEYS wrong-list-hash", WRONG_TYPE),
            ("HVALS wrong-list-hash", WRONG_TYPE),
            ("HDEL wrong-list-hash a b", WRONG_TYPE),
            ("HEXISTS wrong-list-hash a", WRONG_TYPE),
            ("HLEN wrong-list-hash", WRONG_TYPE),
            ("HINCRBY wrong-list-hash a 1", WRONG_TYPE),
            ("HINCRBY wrong-list-hash a x", NOT_A_NUMBER),
        ] {
            run(connection, line, reply);
        }
        expect_list(connection, b"wrong-list-hash", &["a", "5"]);
    });
}

#[test]
fn set_and_setex_replace_a_list() {
    for (key, command) in [
        ("wrong-set", "SET KEY value"),
        ("wrong-set-xx", "SET KEY value XX"),
        ("wrong-setex", "SETEX KEY 5000 value"),
    ] {
        check(&[
            (&format!("RPUSH {key} a b"), b":2\r\n"),
            (&command.replace("KEY", key), OK),
            (&format!("GET {key}"), b"$5\r\nvalue\r\n"),
            (&format!("LLEN {key}"), WRONG_TYPE),
            (&format!("DEL {key}"), b":1\r\n"),
            (&format!("RPUSH {key} c"), b":1\r\n"),
            (&format!("LRANGE {key} 0 -1"), &array(&["c"])),
        ]);
    }
}
