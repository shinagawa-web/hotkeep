use std::thread::sleep;
use std::time::Duration;
use support::{
    Connection, MISSING, OK, array, bulk, check, expect_list, expect_seconds_left, expect_set, get,
    hgetall, on_connection, on_connections, run,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const TWO: &[u8] = b":2\r\n";
const FOREVER: &[u8] = b":-1\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const SAME: &[u8] = b"-ERR source and destination objects are the same\r\n";
const NO_DATABASE: &[u8] = b"-ERR DB index is out of range\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const TOO_LARGE: &[u8] =
    b"-ERR value is out of range, value must between -2147483648 and 2147483647\r\n";
const COPY_COUNT: &[u8] = b"-ERR wrong number of arguments for 'copy' command\r\n";
const MOVE_COUNT: &[u8] = b"-ERR wrong number of arguments for 'move' command\r\n";

fn select(connection: &mut Connection, database: usize) {
    run(connection, &format!("SELECT {database}"), OK);
}

fn add_each_type(connection: &mut Connection, name: &str) {
    run(connection, &format!("SET {name}-string value"), OK);
    run(connection, &format!("RPUSH {name}-list a b"), TWO);
    run(connection, &format!("HSET {name}-hash a 1 b 2"), TWO);
    run(connection, &format!("SADD {name}-set a b"), TWO);
    run(connection, &format!("ZADD {name}-zset 1 a 2 b"), TWO);
}

fn on_each_type(connection: &mut Connection, start: &str, end: &str, reply: &[u8]) {
    for kind in ["string", "list", "hash", "set", "zset"] {
        run(connection, &format!("{start}-{kind}{end}"), reply);
    }
}

fn expect_each_type(connection: &mut Connection, name: &str) {
    let key = |kind| format!("{name}-{kind}").into_bytes();
    get(connection, &key("string"), &bulk(b"value"));
    expect_list(connection, &key("list"), &["a", "b"]);
    hgetall(connection, &key("hash"), &[("a", "1"), ("b", "2")]);
    expect_set(connection, &key("set"), &["a", "b"]);
    let line = format!("ZRANGE {name}-zset 0 -1");
    run(connection, &line, &array(&["a", "b"]));
}

#[test]
fn copy_each_type() {
    on_connection(|connection| {
        add_each_type(connection, "copied");
        on_each_type(connection, "EXISTS copied", "", ONE);
        for kind in ["string", "list", "hash", "set", "zset"] {
            let key = format!("copied-{kind}");
            run(connection, &format!("COPY {key} {key} DB 3"), ONE);
        }
        expect_each_type(connection, "copied");
        on_each_type(connection, "DEL copied", "", ONE);
        select(connection, 3);
        expect_each_type(connection, "copied");
    });
}

#[test]
fn a_copy_changes_alone() {
    on_connection(|connection| {
        run(connection, "RPUSH alone a", ONE);
        run(connection, "COPY alone alone DB 1", ONE);
        run(connection, "RPUSH alone b", TWO);
        select(connection, 1);
        expect_list(connection, b"alone", &["a"]);
        run(connection, "LPOP alone", &bulk(b"a"));
        select(connection, 0);
        expect_list(connection, b"alone", &["a", "b"]);
    });
}

#[test]
fn copy_onto_a_key() {
    check(&[
        ("SET onto zero", OK),
        ("COPY onto onto-2 DB 2", ONE),
        ("EXISTS onto-2", ZERO),
        ("SELECT 2", OK),
        ("GET onto-2", b"$4\r\nzero\r\n"),
        ("RPUSH onto a", ONE),
        ("SELECT 0", OK),
        ("COPY onto onto DB 2", ZERO),
        ("SELECT 2", OK),
        ("TYPE onto", b"+list\r\n"),
        ("SELECT 0", OK),
        ("COPY onto onto REPLACE DB 2", ONE),
        ("copy onto onto db 2 replace", ONE),
        ("COPY no-onto onto DB 2 REPLACE", ZERO),
        ("SELECT 2", OK),
        ("GET onto", b"$4\r\nzero\r\n"),
        ("COPY onto-2 back DB 0", ONE),
        ("EXISTS back", ZERO),
        ("SELECT 0", OK),
        ("GET back", b"$4\r\nzero\r\n"),
    ]);
}

#[test]
fn copy_to_the_selected_database() {
    check(&[
        ("SELECT 4", OK),
        ("SET same four", OK),
        ("COPY same same", SAME),
        ("COPY same same DB 4", SAME),
        ("COPY same same DB 4 REPLACE", SAME),
        ("COPY no-same no-same DB 4", SAME),
        ("COPY same same-2 DB 4", ONE),
        ("GET same-2", b"$4\r\nfour\r\n"),
        ("COPY same same-3", ONE),
        ("GET same-3", b"$4\r\nfour\r\n"),
        ("SELECT 0", OK),
        ("EXISTS same same-2 same-3", ZERO),
    ]);
}

#[test]
fn the_last_db_of_copy_counts() {
    check(&[
        ("SET last value", OK),
        ("COPY last last DB 5 DB 6", ONE),
        ("COPY last last DB 5 DB 0", SAME),
        ("COPY last last DB 16 DB 5", NO_DATABASE),
        ("SELECT 5", OK),
        ("EXISTS last", ZERO),
        ("SELECT 6", OK),
        ("EXISTS last", ONE),
    ]);
}

#[test]
fn copy_with_expiry() {
    on_connection(|connection| {
        run(connection, "SET timed value EX 5000", OK);
        run(connection, "SET plain value", OK);
        select(connection, 7);
        run(connection, "SET plain other EX 9000", OK);
        select(connection, 0);
        run(connection, "COPY timed timed DB 7", ONE);
        run(connection, "COPY plain plain DB 7 REPLACE", ONE);
        run(connection, "PERSIST timed", ONE);
        select(connection, 7);
        expect_seconds_left(connection, "timed", 5000);
        run(connection, "TTL plain", FOREVER);
    });
}

#[test]
fn copy_errors() {
    on_connection(|connection| {
        run(connection, "SET wrong value", OK);
        for (options, error) in [
            ("DB 16", NO_DATABASE),
            ("DB -1", NO_DATABASE),
            ("DB word", NOT_A_NUMBER),
            ("DB ", NOT_A_NUMBER),
            ("DB 01", NOT_A_NUMBER),
            ("DB 2147483648", TOO_LARGE),
            ("DB 9223372036854775808", NOT_A_NUMBER),
            ("DB", SYNTAX),
            ("REPLACE DB", SYNTAX),
            ("DB REPLACE", NOT_A_NUMBER),
            ("DB 1 extra", SYNTAX),
            ("DB 16 extra", NO_DATABASE),
            ("DB word extra", NOT_A_NUMBER),
            ("extra DB 16", SYNTAX),
        ] {
            for keys in ["wrong wrong-2", "no-wrong wrong-2", "wrong wrong"] {
                run(connection, &format!("COPY {keys} {options}"), error);
            }
        }
        run(connection, "COPY wrong", COPY_COUNT);
        run(connection, "EXISTS wrong-2", ZERO);
        select(connection, 1);
        run(connection, "EXISTS wrong wrong-2", ZERO);
    });
}

#[test]
fn move_each_type() {
    on_connection(|connection| {
        add_each_type(connection, "moved");
        on_each_type(connection, "MOVE moved", " 8", ONE);
        on_each_type(connection, "EXISTS moved", "", ZERO);
        on_each_type(connection, "move moved", " 8", ZERO);
        select(connection, 8);
        expect_each_type(connection, "moved");
        on_each_type(connection, "MOVE moved", " 0", ONE);
        on_each_type(connection, "EXISTS moved", "", ZERO);
        select(connection, 0);
        expect_each_type(connection, "moved");
    });
}

#[test]
fn move_onto_a_key() {
    check(&[
        ("SET taken zero", OK),
        ("SELECT 9", OK),
        ("SET taken nine EX 5000", OK),
        ("SELECT 0", OK),
        ("MOVE taken 9", ZERO),
        ("GET taken", b"$4\r\nzero\r\n"),
        ("SELECT 9", OK),
        ("GET taken", b"$4\r\nnine\r\n"),
        ("DEL taken", ONE),
        ("SELECT 0", OK),
        ("MOVE taken 9", ONE),
        ("GET taken", MISSING),
        ("SELECT 9", OK),
        ("GET taken", b"$4\r\nzero\r\n"),
        ("TTL taken", FOREVER),
    ]);
}

#[test]
fn move_with_expiry() {
    on_connection(|connection| {
        run(connection, "SET kept value EX 5000", OK);
        run(connection, "MOVE kept 10", ONE);
        run(connection, "SET kept again", OK);
        run(connection, "TTL kept", FOREVER);
        select(connection, 10);
        expect_seconds_left(connection, "kept", 5000);
        run(connection, "EXPIREAT kept 1", ONE);
        run(connection, "EXISTS kept", ZERO);
        select(connection, 0);
        get(connection, b"kept", &bulk(b"again"));
    });
}

#[test]
fn expired_keys_do_not_count() {
    on_connection(|connection| {
        run(connection, "SET gone value PX 1", OK);
        run(connection, "SET free value", OK);
        run(connection, "SET free-2 value", OK);
        select(connection, 11);
        run(connection, "SET free old PX 1", OK);
        run(connection, "SET free-2 old PX 1", OK);
        sleep(Duration::from_millis(20));
        select(connection, 0);
        run(connection, "MOVE gone 11", ZERO);
        run(connection, "COPY gone gone DB 11", ZERO);
        run(connection, "MOVE free 11", ONE);
        run(connection, "COPY free-2 free-2 DB 11", ONE);
        select(connection, 11);
        run(connection, "EXISTS gone", ZERO);
        run(connection, "TTL free", FOREVER);
        run(connection, "TTL free-2", FOREVER);
        run(connection, "MGET free free-2", &array(&["value", "value"]));
    });
}

#[test]
fn a_key_that_expires_after_the_move() {
    on_connection(|connection| {
        run(connection, "SET ending value EX 5000", OK);
        run(connection, "COPY ending ending DB 13", ONE);
        run(connection, "MOVE ending 12", ONE);
        select(connection, 12);
        run(connection, "PEXPIRE ending 1", ONE);
        sleep(Duration::from_millis(20));
        get(connection, b"ending", MISSING);
        select(connection, 13);
        get(connection, b"ending", &bulk(b"value"));
    });
}

#[test]
fn move_errors() {
    on_connection(|connection| {
        run(connection, "SET stays value", OK);
        for (database, error) in [
            ("0", SAME),
            ("16", NO_DATABASE),
            ("-1", NO_DATABASE),
            ("word", NOT_A_NUMBER),
            ("", NOT_A_NUMBER),
            ("01", NOT_A_NUMBER),
            ("2147483648", TOO_LARGE),
            ("9223372036854775808", NOT_A_NUMBER),
            ("1 2", SYNTAX),
        ] {
            for key in ["stays", "no-stays"] {
                run(connection, &format!("MOVE {key} {database}"), error);
            }
        }
        run(connection, "MOVE", MOVE_COUNT);
        run(connection, "MOVE stays", MOVE_COUNT);
        run(connection, "MOVE no-stays 1", ZERO);
        get(connection, b"stays", &bulk(b"value"));
        select(connection, 14);
        run(connection, "MOVE stays 14", SAME);
        run(connection, "MOVE stays 0", ZERO);
    });
}

#[test]
fn other_connections_see_moved_and_copied_keys() {
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        select(second, 15);
        run(first, "SET seen value", OK);
        run(first, "COPY seen seen-2 DB 15", ONE);
        run(first, "MOVE seen 15", ONE);
        run(second, "MGET seen seen-2", &array(&["value", "value"]));
        run(second, "MOVE seen 0", ONE);
        get(first, b"seen", &bulk(b"value"));
        get(first, b"seen-2", MISSING);
    });
}
