use support::{
    Connection, MISSING, OK, check, expect_list, expect_set, hgetall, on_connection, run,
};

const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const NOT_A_COUNT: &[u8] = b"-ERR value is out of range, must be positive\r\n";
const DECREMENT_OVERFLOW: &[u8] = b"-ERR decrement would overflow\r\n";
const SYNTAX_ERROR: &[u8] = b"-ERR syntax error\r\n";

fn check_counts(connection: &mut Connection, key: &str) {
    for (name, arguments) in [
        ("sadd", &[""][..]),
        ("srem", &[""]),
        ("smembers", &[" a", " a b"]),
        ("sismember", &[""]),
        ("scard", &[" a", " a b"]),
        ("spop", &[]),
    ] {
        let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
        run(connection, name, error.as_bytes());
        for arguments in arguments {
            let line = format!("{} {key}{arguments}", name.to_uppercase());
            run(connection, &line, error.as_bytes());
        }
    }
    for line in [
        "SISMEMBER KEY a b",
        "SISMEMBER KEY a a",
        "SISMEMBER KEY a b c",
        "SPOP KEY 1 2",
        "SPOP KEY 0 0",
        "SPOP KEY x 2",
        "SPOP KEY -1 2",
        "SPOP KEY 1 2 3",
    ] {
        run(connection, &line.replace("KEY", key), SYNTAX_ERROR);
    }
}

fn check_set_commands(connection: &mut Connection, key: &str) {
    for (line, reply) in [
        ("SADD KEY a", WRONG_TYPE),
        ("SADD KEY a b", WRONG_TYPE),
        ("SREM KEY a", WRONG_TYPE),
        ("SREM KEY a b", WRONG_TYPE),
        ("SMEMBERS KEY", WRONG_TYPE),
        ("SISMEMBER KEY a", WRONG_TYPE),
        ("SCARD KEY", WRONG_TYPE),
        ("SPOP KEY", WRONG_TYPE),
        ("SPOP KEY 0", WRONG_TYPE),
        ("SPOP KEY 1", WRONG_TYPE),
        ("SPOP KEY -1", NOT_A_COUNT),
        ("SPOP KEY x", NOT_A_COUNT),
    ] {
        run(connection, &line.replace("KEY", key), reply);
    }
    check_counts(connection, key);
}

fn check_on_a_set(key: &str, steps: &[(&str, &[u8])]) {
    on_connection(|connection| {
        run(connection, &format!("SADD {key} a 5"), b":2\r\n");
        for (line, reply) in steps {
            run(connection, &line.replace(" KEY", &format!(" {key}")), reply);
        }
        expect_set(connection, key.as_bytes(), &["a", "5"]);
    });
}

#[test]
fn wrong_number_of_arguments() {
    on_connection(|connection| {
        check_counts(connection, "wrong-count");
        run(connection, "EXISTS wrong-count", b":0\r\n");
    });
}

#[test]
fn wrong_number_of_arguments_on_a_set() {
    on_connection(|connection| {
        run(connection, "SADD wrong-count-set a b", b":2\r\n");
        check_counts(connection, "wrong-count-set");
        expect_set(connection, b"wrong-count-set", &["a", "b"]);
    });
}

#[test]
fn set_commands_on_a_string() {
    on_connection(|connection| {
        run(connection, "SET wrong-string a", OK);
        check_set_commands(connection, "wrong-string");
        run(connection, "GET wrong-string", b"$1\r\na\r\n");
    });
}

#[test]
fn set_commands_on_a_hash() {
    on_connection(|connection| {
        run(connection, "HSET wrong-hash a 5 b 6", b":2\r\n");
        check_set_commands(connection, "wrong-hash");
        hgetall(connection, b"wrong-hash", &[("a", "5"), ("b", "6")]);
    });
}

#[test]
fn set_commands_on_a_list() {
    on_connection(|connection| {
        run(connection, "RPUSH wrong-list a b", b":2\r\n");
        check_set_commands(connection, "wrong-list");
        expect_list(connection, b"wrong-list", &["a", "b"]);
    });
}

#[test]
fn string_commands_on_a_set() {
    check(&[("SET wrong-other value", OK)]);
    check_on_a_set(
        "wrong-set-string",
        &[
            ("GET KEY", WRONG_TYPE),
            ("INCR KEY", WRONG_TYPE),
            ("DECR KEY", WRONG_TYPE),
            ("INCRBY KEY 2", WRONG_TYPE),
            ("DECRBY KEY 2", WRONG_TYPE),
            ("INCRBY KEY x", NOT_A_NUMBER),
            ("DECRBY KEY x", NOT_A_NUMBER),
            ("DECRBY KEY -9223372036854775808", DECREMENT_OVERFLOW),
            (
                "MGET KEY wrong-other KEY",
                b"*3\r\n$-1\r\n$5\r\nvalue\r\n$-1\r\n",
            ),
            ("SET KEY value NX", MISSING),
        ],
    );
}

#[test]
fn hash_commands_on_a_set() {
    check_on_a_set(
        "wrong-set-hash",
        &[
            ("HSET KEY a 1", WRONG_TYPE),
            ("HSET KEY a 1 b 2", WRONG_TYPE),
            ("HMSET KEY a 1", WRONG_TYPE),
            ("HSETNX KEY a 1", WRONG_TYPE),
            ("HGET KEY a", WRONG_TYPE),
            ("HMGET KEY a b", WRONG_TYPE),
            ("HGETALL KEY", WRONG_TYPE),
            ("HKEYS KEY", WRONG_TYPE),
            ("HVALS KEY", WRONG_TYPE),
            ("HDEL KEY a b", WRONG_TYPE),
            ("HEXISTS KEY a", WRONG_TYPE),
            ("HLEN KEY", WRONG_TYPE),
            ("HINCRBY KEY a 1", WRONG_TYPE),
            ("HINCRBY KEY a x", NOT_A_NUMBER),
        ],
    );
}

#[test]
fn list_commands_on_a_set() {
    check_on_a_set(
        "wrong-set-list",
        &[
            ("LPUSH KEY a", WRONG_TYPE),
            ("RPUSH KEY a b", WRONG_TYPE),
            ("LPOP KEY", WRONG_TYPE),
            ("LPOP KEY 0", WRONG_TYPE),
            ("LPOP KEY 1", WRONG_TYPE),
            ("LPOP KEY -1", NOT_A_COUNT),
            ("RPOP KEY", WRONG_TYPE),
            ("RPOP KEY 0", WRONG_TYPE),
            ("RPOP KEY 1", WRONG_TYPE),
            ("RPOP KEY x", NOT_A_COUNT),
            ("LLEN KEY", WRONG_TYPE),
            ("LRANGE KEY 0 -1", WRONG_TYPE),
            ("LRANGE KEY x 1", NOT_A_NUMBER),
            ("LINDEX KEY 0", WRONG_TYPE),
            ("LINDEX KEY x", WRONG_TYPE),
            ("LTRIM KEY 1 0", WRONG_TYPE),
            ("LTRIM KEY 0 x", NOT_A_NUMBER),
        ],
    );
}

#[test]
fn set_and_setex_replace_a_set() {
    for (key, command) in [
        ("wrong-set", "SET KEY value"),
        ("wrong-set-xx", "SET KEY value XX"),
        ("wrong-setex", "SETEX KEY 5000 value"),
    ] {
        check(&[
            (&format!("SADD {key} a b"), b":2\r\n"),
            (&command.replace("KEY", key), OK),
            (&format!("GET {key}"), b"$5\r\nvalue\r\n"),
            (&format!("SCARD {key}"), WRONG_TYPE),
            (&format!("DEL {key}"), b":1\r\n"),
            (&format!("SADD {key} c"), b":1\r\n"),
            (&format!("SMEMBERS {key}"), b"*1\r\n$1\r\nc\r\n"),
        ]);
    }
}
