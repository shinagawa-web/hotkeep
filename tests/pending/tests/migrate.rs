use support::{
    Connection, MISSING, OK, OwnServer, array, bulk, expect_list, expect_seconds_left, expect_set,
    get, hgetall, on_connection, on_connections, request, run, set, start_server,
    start_server_with,
};

const NO_KEY: &[u8] = b"+NOKEY\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const BUSY: &[u8] =
    b"-ERR Target instance replied with error: BUSYKEY Target key name already exists.\r\n";
const NO_PASSWORD: &[u8] =
    b"-ERR Target instance replied with error: NOAUTH Authentication required.\r\n";
const WRONG_PASSWORD: &[u8] = b"-ERR Target instance replied with error: \
    WRONGPASS invalid username-password pair or user is disabled.\r\n";
const NOT_REACHED: &[u8] = b"-IOERR error or timeout writing to target instance\r\n";
const NOT_ANSWERED: &[u8] = b"-IOERR error or timeout reading to target instance\r\n";
const FAR: &str = "4000000000000";

fn migrate(connection: &mut Connection, target: &OwnServer, key: &str, more: &str, reply: &[u8]) {
    let line = format!("MIGRATE 127.0.0.1 {} {key} 0 4000{more}", target.port());
    println!("{line}");
    run(connection, &line, reply);
}

fn with_target(exchanges: impl FnOnce(&mut Connection, &OwnServer, &mut Connection)) {
    let target = start_server();
    let mut there = target.connect("target: ");
    on_connection(|here| exchanges(here, &target, &mut there));
    there.expect_nothing_more();
}

#[test]
fn one_key_moves() {
    with_target(|here, target, there| {
        set(here, b"one", b"value");
        set(here, b"one:other", b"other");
        migrate(here, target, "one", "", OK);
        get(here, b"one", MISSING);
        get(there, b"one", &bulk(b"value"));
        run(there, "PTTL one", b":-1\r\n");
        run(there, "DBSIZE", b":1\r\n");
        migrate(here, target, "one", "", NO_KEY);
        get(here, b"one:other", &bulk(b"other"));
        set(here, b"", b"empty name");
        migrate(here, target, "", "", OK);
        get(there, b"", &bulk(b"empty name"));
    });
}

#[test]
fn several_keys_move() {
    with_target(|here, target, there| {
        run(here, "MSET several:1 a several:2 b several:3 c", OK);
        migrate(here, target, "", " KEYS several:1 none several:2", OK);
        run(here, "EXISTS several:1 several:2 several:3", b":1\r\n");
        run(there, "MGET several:1 several:2", &array(&["a", "b"]));
        run(there, "DBSIZE", b":2\r\n");
        let names: Vec<_> = (0..500).map(|n| format!("several:many:{n}")).collect();
        for name in &names {
            set(here, name.as_bytes(), name.as_bytes());
        }
        let names_line = names.join(" ");
        migrate(here, target, "", &format!(" keys {names_line}"), OK);
        run(here, &format!("EXISTS {names_line}"), b":0\r\n");
        run(there, &format!("MGET {names_line}"), &array(&names));
    });
}

#[test]
fn a_copy_leaves_the_key() {
    with_target(|here, target, there| {
        run(here, "SET copied value EX 5000", OK);
        migrate(here, target, "copied", " COPY", OK);
        get(here, b"copied", &bulk(b"value"));
        get(there, b"copied", &bulk(b"value"));
        expect_seconds_left(here, "copied", 5000);
        expect_seconds_left(there, "copied", 5000);
        migrate(here, target, "copied", " COPY", BUSY);
        set(here, b"copied", b"new");
        migrate(here, target, "", " copy replace KEYS copied", OK);
        get(here, b"copied", &bulk(b"new"));
        get(there, b"copied", &bulk(b"new"));
        run(there, "PTTL copied", b":-1\r\n");
    });
}

#[test]
fn a_key_present_at_the_target() {
    with_target(|here, target, there| {
        run(here, "MSET present:1 a present:2 b present:3 c", OK);
        run(there, "RPUSH present:2 old", b":1\r\n");
        migrate(here, target, "present:2", "", BUSY);
        get(here, b"present:2", &bulk(b"b"));
        let keys = " KEYS present:1 present:2 present:3";
        migrate(here, target, "", keys, BUSY);
        run(here, "EXISTS present:1 present:3", b":0\r\n");
        get(here, b"present:2", &bulk(b"b"));
        run(there, "MGET present:1 present:3", &array(&["a", "c"]));
        expect_list(there, b"present:2", &["old"]);
        migrate(here, target, "present:2", " REPLACE", OK);
        get(here, b"present:2", MISSING);
        get(there, b"present:2", &bulk(b"b"));
    });
}

#[test]
fn missing_keys() {
    with_target(|here, target, there| {
        migrate(here, target, "missing", "", NO_KEY);
        migrate(here, target, "missing", " COPY REPLACE", NO_KEY);
        migrate(here, target, "", " KEYS missing:1 missing:2", NO_KEY);
        migrate(here, target, "", " KEYS", NO_KEY);
        run(there, "DBSIZE", b":0\r\n");
        let gone = start_server();
        gone.kill();
        migrate(here, &gone, "missing", "", NO_KEY);
    });
}

#[test]
fn a_target_with_a_password() {
    let target = start_server_with(&[], &[("PASSWORD", "secret")]);
    let mut there = target.connect("target: ");
    run(&mut there, "AUTH secret", OK);
    on_connection(|here| {
        set(here, b"locked", b"value");
        migrate(here, &target, "locked", "", NO_PASSWORD);
        migrate(here, &target, "locked", " AUTH wrong", WRONG_PASSWORD);
        get(here, b"locked", &bulk(b"value"));
        get(&mut there, b"locked", MISSING);
        migrate(here, &target, "locked", " AUTH secret", OK);
        get(here, b"locked", MISSING);
        get(&mut there, b"locked", &bulk(b"value"));
    });
}

#[test]
fn a_target_with_a_user_and_a_password() {
    let target = start_server_with(&[], &[("PASSWORD", "secret")]);
    let mut there = target.connect("target: ");
    run(&mut there, "AUTH secret", OK);
    on_connection(|here| {
        run(here, "MSET user:1 a user:2 b", OK);
        for login in ["default wrong", "nobody secret"] {
            let more = format!(" AUTH2 {login}");
            migrate(here, &target, "user:1", &more, WRONG_PASSWORD);
        }
        run(here, "EXISTS user:1 user:2", b":2\r\n");
        let more = " AUTH2 default secret KEYS user:1 user:2";
        migrate(here, &target, "", more, OK);
        run(here, "EXISTS user:1 user:2", b":0\r\n");
        run(&mut there, "MGET user:1 user:2", &array(&["a", "b"]));
    });
}

#[test]
fn a_password_the_target_does_not_need() {
    with_target(|here, target, there| {
        set(here, b"open", b"value");
        let error = b"-ERR Target instance replied with error: ERR AUTH <password> called without \
            any password configured for the default user. \
            Are you sure your configuration is correct?\r\n";
        migrate(here, target, "open", " AUTH secret", error);
        get(here, b"open", &bulk(b"value"));
        run(there, "PING", b"+PONG\r\n");
    });
}

#[test]
fn all_types_move_with_their_expiries() {
    with_target(|here, target, there| {
        let numbers: Vec<_> = (0..1500).map(|number| number.to_string()).collect();
        let pairs: Vec<_> = numbers.iter().map(|n| (n, n)).collect();
        let pairs_line: Vec<_> = numbers.iter().map(|n| format!("{n} {n}")).collect();
        let values = numbers.join(" ");
        let pairs_line = pairs_line.join(" ");
        run(here, "SET type:text 12", OK);
        run(here, &format!("RPUSH type:list {values}"), b":1500\r\n");
        run(here, &format!("SADD type:set {values}"), b":1500\r\n");
        run(here, &format!("HSET type:hash {pairs_line}"), b":1500\r\n");
        run(here, "ZADD type:sorted inf c 0.1 b -inf a", b":3\r\n");
        run(here, "SETBIT type:bits 1000 1", b":0\r\n");
        run(here, "PFADD type:counter a b c", b":1\r\n");
        let line = format!("HPEXPIREAT type:hash {FAR} FIELDS 1 7");
        run(here, &line, b"*1\r\n:1\r\n");
        let names = ["text", "list", "set", "hash", "sorted", "bits", "counter"]
            .map(|name| format!("type:{name}"));
        for name in &names {
            run(here, &format!("EXPIRE {name} 5000"), b":1\r\n");
        }
        migrate(here, target, "", &format!(" KEYS {}", names.join(" ")), OK);
        for name in &names {
            run(here, &format!("EXISTS {name}"), b":0\r\n");
            expect_seconds_left(there, name, 5000);
        }
        run(there, "INCR type:text", b":13\r\n");
        expect_list(there, b"type:list", &numbers);
        expect_set(there, b"type:set", &numbers);
        hgetall(there, b"type:hash", &pairs);
        let times = format!("*2\r\n:-1\r\n:{FAR}\r\n");
        let line = "HPEXPIRETIME type:hash FIELDS 2 6 7";
        run(there, line, times.as_bytes());
        let scores = array(&["a", "-inf", "b", "0.1", "c", "inf"]);
        run(there, "ZRANGE type:sorted 0 -1 WITHSCORES", &scores);
        run(there, "BITCOUNT type:bits", b":1\r\n");
        run(there, "PFCOUNT type:counter", b":3\r\n");
    });
}

#[test]
fn a_target_that_is_not_there() {
    with_target(|here, target, there| {
        run(here, "MSET away:1 a away:2 b", OK);
        migrate(here, target, "away:1", " COPY", OK);
        get(there, b"away:1", &bulk(b"a"));
        target.kill();
        let mut line = String::new();
        for (key, more) in [("away:1", " REPLACE"), ("", " KEYS away:1 away:2")] {
            line = format!("MIGRATE 127.0.0.1 {} {key} 0 500{more}", target.port());
            let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
            here.send(&request(&words));
            let reply = here.receive_exactly(NOT_REACHED.len());
            assert!(reply.starts_with(b"-IOERR "), "{}", reply.escape_ascii());
        }
        run(here, "MGET away:1 away:2", &array(&["a", "b"]));
        target.start_again();
        run(here, &line, OK);
        *there = target.connect("target again: ");
        run(there, "MGET away:1 away:2", &array(&["a", "b"]));
    });
}

#[test]
fn a_paused_target() {
    with_target(|here, target, there| {
        set(here, b"paused", b"value");
        target.pause();
        let line = format!("MIGRATE 127.0.0.1 {} paused 0 100 REPLACE", target.port());
        run(here, &line, NOT_ANSWERED);
        get(here, b"paused", &bulk(b"value"));
        target.go_on();
        run(there, "PING", b"+PONG\r\n");
        migrate(here, target, "paused", " REPLACE", OK);
        get(here, b"paused", MISSING);
        get(there, b"paused", &bulk(b"value"));
    });
}

#[test]
fn a_value_of_5_megabytes_moves() {
    with_target(|here, target, there| {
        let value: Vec<_> = (0..5 * 1024 * 1024u32)
            .map(|number| (number.wrapping_mul(number) >> 9) as u8)
            .collect();
        set(here, b"large", &value);
        migrate(here, target, "large", "", OK);
        get(here, b"large", MISSING);
        get(there, b"large", &bulk(&value));
    });
}

#[test]
fn keys_move_between_databases() {
    with_target(|here, target, there| {
        run(here, "SELECT 5", OK);
        set(here, b"database", b"five");
        let line = format!("MIGRATE 127.0.0.1 {} database 3 4000", target.port());
        run(here, &line, OK);
        get(there, b"database", MISSING);
        run(there, "SELECT 3", OK);
        get(there, b"database", &bulk(b"five"));
        set(here, b"database", b"again");
        let line = format!("MIGRATE 127.0.0.1 {} database 99 4000", target.port());
        let error = b"-ERR Target instance replied with error: ERR DB index is out of range\r\n";
        run(here, &line, error);
        get(here, b"database", &bulk(b"again"));
    });
}

#[test]
fn migrate_in_a_transaction() {
    with_target(|here, target, there| {
        set(here, b"queued", b"value");
        run(here, "MULTI", OK);
        migrate(here, target, "queued", "", QUEUED);
        migrate(here, target, "queued", "", QUEUED);
        run(here, "EXISTS queued", QUEUED);
        run(here, "EXEC", b"*3\r\n+OK\r\n+NOKEY\r\n:0\r\n");
        get(there, b"queued", &bulk(b"value"));
    });
}

#[test]
fn a_moved_key_counts_as_changed() {
    let target = start_server();
    on_connections(2, |connections| {
        let [watching, other] = connections else {
            unreachable!()
        };
        set(other, b"watched", b"value");
        migrate(other, &target, "watched", " COPY", OK);
        for (more, reply, result) in [
            ("", BUSY, &b"*1\r\n+PONG\r\n"[..]),
            (" COPY REPLACE", OK, b"*1\r\n+PONG\r\n"),
            (" REPLACE", OK, b"*-1\r\n"),
        ] {
            run(watching, "WATCH watched", OK);
            migrate(other, &target, "watched", more, reply);
            run(watching, "MULTI", OK);
            run(watching, "PING", QUEUED);
            run(watching, "EXEC", result);
        }
    });
}

#[test]
fn errors_of_migrate() {
    with_target(|here, target, there| {
        set(here, b"wrong", b"value");
        let count: &[u8] = b"-ERR wrong number of arguments for 'migrate' command\r\n";
        run(here, "MIGRATE", count);
        run(here, "MIGRATE 127.0.0.1 1 wrong 0", count);
        for more in [" BAD", " AUTH", " AUTH2", " AUTH2 default", " COPY BAD"] {
            migrate(here, target, "wrong", more, SYNTAX);
        }
        let error = b"-ERR When using MIGRATE KEYS option, \
            the key argument must be set to the empty string\r\n";
        migrate(here, target, "wrong", " KEYS wrong", error);
        for numbers in ["x 1000", "0 x", "0 1.5"] {
            for key in ["wrong", "none"] {
                let line = format!("MIGRATE 127.0.0.1 {} {key} {numbers}", target.port());
                run(here, &line, NOT_A_NUMBER);
            }
        }
        get(here, b"wrong", &bulk(b"value"));
        run(there, "DBSIZE", b":0\r\n");
    });
}
