use std::thread::sleep;
use std::time::Duration;
use support::{MISSING, OK, array, check, expect_list, on_connection, on_connections, run};

const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR One or more scores can't be converted into double\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const PONG: &[u8] = b"*1\r\n+PONG\r\n";
const NOT_DONE: &[u8] = b"*-1\r\n";
const MAKE: [(&str, &[u8]); 6] = [
    ("SET KEY value", OK),
    ("HSET KEY f v", b":1\r\n"),
    ("RPUSH KEY a b c d", b":4\r\n"),
    ("SADD KEY x y z", b":3\r\n"),
    ("ZADD KEY 7 x 8 y", b":2\r\n"),
    ("DEL KEY", b":0\r\n"),
];

fn words(text: &str) -> Vec<u8> {
    array(&text.split_whitespace().collect::<Vec<_>>())
}

#[test]
fn store_from_each_type() {
    on_connection(|connection| {
        run(connection, "RPUSH from-list 3 1 2 1", b":4\r\n");
        run(connection, "SADD from-set 3 1 2", b":3\r\n");
        run(connection, "ZADD from-zset 1 3 2 1 3 2", b":3\r\n");
        for (line, expected) in [
            ("SORT from-list STORE from-to", "1 1 2 3"),
            ("sort from-list store from-to desc", "3 2 1 1"),
            ("SORT from-set STORE from-to", "1 2 3"),
            ("SORT from-set DESC LIMIT 1 2 STORE from-to", "2 1"),
            ("SORT from-zset ALPHA STORE from-to", "1 2 3"),
            ("SORT from-zset BY nosort STORE from-to", "3 1 2"),
            ("SORT from-zset BY nosort DESC STORE from-to", "2 1 3"),
            ("SORT from-list BY nosort STORE from-to", "3 1 2 1"),
        ] {
            let values: Vec<_> = expected.split(' ').collect();
            let count = format!(":{}\r\n", values.len());
            run(connection, line, count.as_bytes());
            expect_list(connection, b"from-to", &values);
            run(connection, "TYPE from-to", b"+list\r\n");
        }
        expect_list(connection, b"from-list", &["3", "1", "2", "1"]);
    });
}

#[test]
fn store_onto_a_key_of_each_type() {
    on_connection(|connection| {
        run(connection, "RPUSH onto 2 1", b":2\r\n");
        for (make, reply) in MAKE {
            run(connection, &make.replace("KEY", "onto-to"), reply);
            run(connection, "SORT onto STORE onto-to", b":2\r\n");
            expect_list(connection, b"onto-to", &["1", "2"]);
            run(connection, "DEL onto-to", b":1\r\n");
        }
    });
}

#[test]
fn an_empty_result_deletes_the_key() {
    on_connection(|connection| {
        run(connection, "RPUSH empty 2 1", b":2\r\n");
        for sort in ["empty-none", "empty LIMIT 5 1", "empty LIMIT 0 0"] {
            for (make, reply) in MAKE {
                run(connection, &make.replace("KEY", "empty-to"), reply);
                let line = format!("SORT {sort} STORE empty-to");
                run(connection, &line, b":0\r\n");
                run(connection, "EXISTS empty-to", b":0\r\n");
            }
        }
    });
}

#[test]
fn store_onto_the_source() {
    check(&[
        ("RPUSH own 2 3 1", b":3\r\n"),
        ("SORT own STORE own", b":3\r\n"),
        ("LRANGE own 0 -1", &words("1 2 3")),
        ("SORT own DESC LIMIT 0 2 STORE own", b":2\r\n"),
        ("LRANGE own 0 -1", &words("3 2")),
        ("SADD own-set 2 1", b":2\r\n"),
        ("SORT own-set STORE own-set", b":2\r\n"),
        ("LRANGE own-set 0 -1", &words("1 2")),
        ("SORT own LIMIT 9 1 STORE own", b":0\r\n"),
        ("EXISTS own", b":0\r\n"),
    ]);
}

#[test]
fn a_missing_value_is_stored_as_an_empty_one() {
    on_connection(|connection| {
        run(connection, "RPUSH holes 2 1 3", b":3\r\n");
        run(connection, "MSET holes-1 one holes-3 three", OK);
        run(
            connection,
            "SORT holes GET holes-* STORE holes-to",
            b":3\r\n",
        );
        expect_list(connection, b"holes-to", &["one", "", "three"]);
        let line = "SORT holes GET # GET holes-* STORE holes-to";
        run(connection, line, b":6\r\n");
        let values = ["1", "one", "2", "", "3", "three"];
        expect_list(connection, b"holes-to", &values);
        run(connection, "SORT holes GET none STORE holes-to", b":3\r\n");
        expect_list(connection, b"holes-to", &["", "", ""]);
    });
}

#[test]
fn a_stored_list_can_be_changed() {
    check(&[
        ("RPUSH after 2 1", b":2\r\n"),
        ("SORT after STORE after-to", b":2\r\n"),
        ("RPUSH after-to 3", b":3\r\n"),
        ("LPOP after-to", b"$1\r\n1\r\n"),
        ("LRANGE after-to 0 -1", &words("2 3")),
        ("LRANGE after 0 -1", &words("2 1")),
    ]);
}

#[test]
fn the_last_of_two_targets_counts() {
    check(&[
        ("RPUSH targets 2 1", b":2\r\n"),
        ("SORT targets STORE targets-a STORE targets-b", b":2\r\n"),
        ("EXISTS targets-a", b":0\r\n"),
        ("LRANGE targets-b 0 -1", &words("1 2")),
    ]);
}

#[test]
fn errors_leave_the_target_alone() {
    on_connection(|connection| {
        run(connection, "RPUSH errors a b", b":2\r\n");
        run(connection, "HSET errors-hash f v", b":1\r\n");
        run(connection, "SET errors-to value EX 10000", OK);
        for (line, reply) in [
            ("SORT errors STORE errors-to", NOT_A_NUMBER),
            ("SORT errors LIMIT 0 0 STORE errors-to", NOT_A_NUMBER),
            ("SORT errors-hash STORE errors-to", WRONG_TYPE),
            ("SORT errors-hash STORE errors-to FOO", SYNTAX),
            ("SORT errors ALPHA STORE", SYNTAX),
            ("SORT_RO errors ALPHA STORE errors-to", SYNTAX),
            ("SORT_RO errors-none STORE errors-to", SYNTAX),
        ] {
            run(connection, line, reply);
            run(connection, "GET errors-to", b"$5\r\nvalue\r\n");
        }
    });
}

#[test]
fn the_expiry_of_the_replaced_key_is_gone() {
    on_connection(|connection| {
        run(connection, "RPUSH expiry 2 1", b":2\r\n");
        run(connection, "EXPIRE expiry 10000", b":1\r\n");
        run(connection, "SET expiry-to value EX 10000", OK);
        run(connection, "SORT expiry STORE expiry-to", b":2\r\n");
        run(connection, "TTL expiry-to", b":-1\r\n");
        run(connection, "SET expiry-soon value PX 100", OK);
        run(connection, "SORT expiry STORE expiry-soon", b":2\r\n");
        sleep(Duration::from_millis(200));
        expect_list(connection, b"expiry-soon", &["1", "2"]);
        run(connection, "SORT expiry STORE expiry", b":2\r\n");
        run(connection, "TTL expiry", b":-1\r\n");
    });
}

#[test]
fn inside_a_transaction() {
    let exec = [
        b"*5\r\n:2\r\n".to_vec(),
        words("1 2"),
        NOT_A_NUMBER.to_vec(),
        b":0\r\n".to_vec(),
        b":0\r\n".to_vec(),
    ];
    check(&[
        ("RPUSH queued 2 1", b":2\r\n"),
        ("RPUSH queued-words a", b":1\r\n"),
        ("MULTI", OK),
        ("SORT queued STORE queued-to", QUEUED),
        ("LRANGE queued-to 0 -1", QUEUED),
        ("SORT queued-words STORE queued-to", QUEUED),
        ("SORT queued-none STORE queued-to", QUEUED),
        ("EXISTS queued-to", QUEUED),
        ("EXEC", &exec.concat()),
        ("GET queued-to", MISSING),
    ]);
}

#[test]
fn what_watch_sees() {
    on_connections(2, |connections| {
        let [watching, other] = connections else {
            unreachable!()
        };
        run(other, "RPUSH watched 2 1", b":2\r\n");
        run(other, "RPUSH watched-words a", b":1\r\n");
        for (make, sort, reply, exec) in [
            (
                "SET",
                "watched STORE watched-to",
                b":2\r\n".as_slice(),
                NOT_DONE,
            ),
            ("DEL", "watched STORE watched-to", b":2\r\n", NOT_DONE),
            ("SET", "watched-none STORE watched-to", b":0\r\n", NOT_DONE),
            ("DEL", "watched-none STORE watched-to", b":0\r\n", PONG),
            ("SET", "watched-words STORE watched-to", NOT_A_NUMBER, PONG),
            ("SET", "watched STORE watched-else", b":2\r\n", PONG),
            ("SET", "watched", &words("1 2"), PONG),
        ] {
            run(other, "SET watched-to value", OK);
            if make == "DEL" {
                run(other, "DEL watched-to", b":1\r\n");
            }
            run(watching, "WATCH watched-to watched", OK);
            run(other, &format!("SORT {sort}"), reply);
            run(watching, "MULTI", OK);
            run(watching, "PING", QUEUED);
            run(watching, "EXEC", exec);
        }
    });
}
