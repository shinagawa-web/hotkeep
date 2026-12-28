use std::ops::Range;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, bulk, exchange, on_connection, on_connections, request};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const MANY: usize = 1000;
const END: &str = "5000000000";

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn run(connection: &mut Connection, line: &str, reply: &str) {
    println!("{}", &line[..line.len().min(200)]);
    send(connection, line);
    connection.expect_reply(format!("{}\r\n", reply.replace(' ', "\r\n")).as_bytes());
}

fn first_line(connection: &mut Connection, line: &str) -> String {
    send(connection, line);
    let mut received = Vec::new();
    while !received.ends_with(b"\r\n") {
        received.extend(connection.receive_exactly(1));
    }
    String::from_utf8(received).unwrap().trim_end().into()
}

fn wait_for(connection: &mut Connection, line: &str, reply: &str) {
    let start = Instant::now();
    while first_line(connection, line) != reply {
        assert!(start.elapsed() < LIMIT, "{line} is never {reply}");
        sleep(PAUSE);
    }
}

fn expect_ends(connection: &mut Connection, key: &str, ends: &str) {
    let line = format!("HEXPIRETIME {key} FIELDS 3 a b c");
    let ends = ends.replace("end", END).replace(' ', " :");
    run(connection, &line, &format!("*3 :{ends}"));
}

fn check(key: &str, steps: &[(&str, &str)], ends: &str) {
    on_connection(|connection| {
        run(connection, &format!("HSET {key} a 1 b 2 c 3"), ":3");
        let line = format!("HEXPIREAT {key} {END} FIELDS 2 a b");
        run(connection, &line, "*2 :1 :1");
        for (line, reply) in steps {
            run(connection, line, reply);
        }
        expect_ends(connection, key, ends);
    });
}

fn check_watched(key: &str, end: bool, line: &str, reply: &str, changes: bool) {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        run(other, &format!("HSET {key} a 1 b 2"), ":2");
        if end {
            let line = format!("HEXPIREAT {key} {END} FIELDS 1 a");
            run(other, &line, "*1 :1");
        }
        run(watcher, &format!("WATCH {key}"), "+OK");
        run(other, line, reply);
        expect_transaction(watcher, changes);
    });
}

fn expect_transaction(watcher: &mut Connection, changes: bool) {
    run(watcher, "MULTI", "+OK");
    run(watcher, "PING", "+QUEUED");
    run(watcher, "EXEC", if changes { "*-1" } else { "*1 +PONG" });
}

fn names(numbers: Range<usize>) -> String {
    let count = numbers.len();
    let names: String = numbers.map(|number| format!(" f{number}")).collect();
    format!("FIELDS {count}{names}")
}

fn set_many_fields(connection: &mut Connection, key: &str) {
    let fields: String = (0..MANY)
        .map(|number| format!(" f{number} {number}"))
        .collect();
    run(
        connection,
        &format!("HSET {key}{fields}"),
        &format!(":{MANY}"),
    );
}

fn list(count: usize, number: &str) -> String {
    format!("*{count}{}", format!(" :{number}").repeat(count))
}

#[test]
fn hset_removes_the_expiry_of_its_fields() {
    check("hset", &[("HSET hset a 9", ":0")], "-1 end -1");
    check("hset-same", &[("HSET hset-same a 1", ":0")], "-1 end -1");
    check("hmset", &[("HMSET hmset b 9 c 9", "+OK")], "end -1 -1");
}

#[test]
fn sums_keep_the_expiry() {
    check(
        "sums",
        &[
            ("HINCRBY sums a 5", ":6"),
            ("HINCRBYFLOAT sums b 0.5", "$3 2.5"),
            ("HINCRBY sums c 1", ":4"),
        ],
        "end end -1",
    );
}

#[test]
fn hsetnx_on_a_present_field_keeps_the_expiry() {
    check("hsetnx", &[("HSETNX hsetnx a 5", ":0")], "end end -1");
}

#[test]
fn deleted_fields_come_back_without_expiry() {
    check(
        "hdel",
        &[("HDEL hdel a", ":1"), ("HSET hdel a 1", ":1")],
        "-1 end -1",
    );
    check(
        "hgetdel",
        &[
            ("HGETDEL hgetdel FIELDS 1 a", "*1 $1 1"),
            ("HSETNX hgetdel a 1", ":1"),
        ],
        "-1 end -1",
    );
    check(
        "past",
        &[
            ("HEXPIRE past 0 FIELDS 1 a", "*1 :2"),
            ("HINCRBY past a 1", ":1"),
        ],
        "-1 end -1",
    );
}

#[test]
fn deleted_keys_come_back_without_expiry() {
    check(
        "del",
        &[("DEL del", ":1"), ("HSET del a 1 b 2", ":2")],
        "-1 -1 -2",
    );
    check(
        "set",
        &[
            ("SET set value", "+OK"),
            ("DEL set", ":1"),
            ("HSET set a 1", ":1"),
        ],
        "-1 -2 -2",
    );
}

#[test]
fn rename_keeps_the_expiry() {
    check(
        "new",
        &[("RENAME new moved", "+OK"), ("RENAME moved new", "+OK")],
        "end end -1",
    );
}

#[test]
fn copy_has_its_own_expiry() {
    check(
        "copied",
        &[
            ("COPY copied copy", ":1"),
            ("HPERSIST copied FIELDS 1 a", "*1 :1"),
            ("HEXPIREAT copy 6000000000 FIELDS 1 b", "*1 :1"),
            (
                "HEXPIRETIME copy FIELDS 3 a b c",
                "*3 :5000000000 :6000000000 :-1",
            ),
        ],
        "-1 end -1",
    );
}

#[test]
fn renamed_and_copied_fields_expire() {
    on_connection(|connection| {
        run(connection, "HSET short a 1 b 2", ":2");
        run(connection, "HPEXPIRE short 50 FIELDS 1 a", "*1 :1");
        run(connection, "COPY short short-copy", ":1");
        run(connection, "RENAME short short-renamed", "+OK");
        for key in ["short-copy", "short-renamed"] {
            wait_for(connection, &format!("HEXISTS {key} a"), ":0");
            wait_for(connection, &format!("HLEN {key}"), ":1");
            run(connection, &format!("HGETALL {key}"), "*2 $1 b $1 2");
        }
    });
}

#[test]
fn expiry_of_the_key_is_separate() {
    check(
        "key",
        &[
            ("TTL key", ":-1"),
            ("EXPIREAT key 6000000000", ":1"),
            ("HEXPIRETIME key FIELDS 2 a c", "*2 :5000000000 :-1"),
            ("HPERSIST key FIELDS 1 b", "*1 :1"),
            ("EXPIRETIME key", ":6000000000"),
            ("PERSIST key", ":1"),
            ("PERSIST key", ":0"),
        ],
        "end -1 -1",
    );
}

#[test]
fn key_expires_before_its_fields() {
    on_connection(|connection| {
        run(connection, "HSET early a 1", ":1");
        run(connection, "HEXPIRE early 5000 FIELDS 1 a", "*1 :1");
        run(connection, "PEXPIRE early 20", ":1");
        wait_for(connection, "EXISTS early", ":0");
        run(connection, "HTTL early FIELDS 1 a", "*1 :-2");
        run(connection, "HSET early a 1", ":1");
        run(connection, "HTTL early FIELDS 1 a", "*1 :-1");
    });
}

#[test]
fn in_a_transaction() {
    check(
        "multi",
        &[
            ("MULTI", "+OK"),
            ("HEXPIREAT multi 6000000000 FIELDS 2 c x", "+QUEUED"),
            ("HEXPIRETIME multi FIELDS 1 c", "+QUEUED"),
            ("HPERSIST multi FIELDS 1 c", "+QUEUED"),
            ("HEXPIRE multi 0 FIELDS 1 a", "+QUEUED"),
            ("HLEN multi", "+QUEUED"),
            ("EXEC", "*5 *2 :1 :-2 *1 :6000000000 *1 :1 *1 :2 :2"),
        ],
        "-2 end -1",
    );
}

#[test]
fn watch_sees_changes_of_the_expiry() {
    for (key, end, arguments, reply) in [
        ("seen-set", false, "HEXPIRE seen-set 5000", "*1 :1"),
        ("seen-past", false, "HEXPIRE seen-past 0", "*1 :2"),
        ("seen-again", true, "HEXPIRE seen-again 5000 XX", "*1 :1"),
        ("seen-persist", true, "HPERSIST seen-persist", "*1 :1"),
    ] {
        check_watched(key, end, &format!("{arguments} FIELDS 1 a"), reply, true);
    }
}

#[test]
fn watch_sees_nothing_when_nothing_changes() {
    for (key, end, line, reply) in [
        (
            "kept-xx",
            false,
            "HEXPIRE kept-xx 5000 XX FIELDS 1 a",
            "*1 :0",
        ),
        (
            "kept-nx",
            true,
            "HEXPIRE kept-nx 5000 NX FIELDS 1 a",
            "*1 :0",
        ),
        (
            "kept-gt",
            true,
            "HEXPIRE kept-gt 5000 GT FIELDS 1 a",
            "*1 :0",
        ),
        (
            "kept-missing",
            true,
            "HEXPIRE kept-missing 5 FIELDS 1 x",
            "*1 :-2",
        ),
        (
            "kept-persist",
            false,
            "HPERSIST kept-persist FIELDS 1 a",
            "*1 :-1",
        ),
        (
            "kept-read",
            true,
            "HEXPIRETIME kept-read FIELDS 1 a",
            "*1 :5000000000",
        ),
    ] {
        check_watched(key, end, line, reply, false);
    }
}

#[test]
fn watch_sees_that_a_field_expires() {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        for (key, others, count, left) in [("gone", "", ":1", ":0"), ("shrunk", " b 2", ":2", ":1")]
        {
            let watched = [50, 500, 5000].iter().any(|time| {
                run(watcher, "UNWATCH", "+OK");
                first_line(other, &format!("DEL {key}"));
                run(other, &format!("HSET {key} a 1{others}"), count);
                run(other, &format!("HPEXPIRE {key} {time} FIELDS 1 a"), "*1 :1");
                run(watcher, &format!("WATCH {key}"), "+OK");
                first_line(watcher, &format!("HEXISTS {key} a")) == ":1"
            });
            assert!(watched, "{key} always expires before it is watched");
            wait_for(other, &format!("HEXISTS {key} a"), ":0");
            wait_for(other, &format!("HLEN {key}"), left);
            expect_transaction(watcher, true);
        }
    });
}

#[test]
fn thousand_fields() {
    on_connection(|connection| {
        set_many_fields(connection, "thousand");
        let all = names(0..MANY);
        let line = format!("HEXPIREAT thousand {END} {all}");
        run(connection, &line, &list(MANY, "1"));
        run(
            connection,
            &format!("HEXPIRETIME thousand {all}"),
            &list(MANY, END),
        );
        let half = names(0..MANY / 2);
        run(
            connection,
            &format!("HPERSIST thousand {half}"),
            &list(MANY / 2, "1"),
        );
        run(
            connection,
            &format!("HTTL thousand {half}"),
            &list(MANY / 2, "-1"),
        );
        let line = format!("HEXPIRE thousand 0 {}", names(MANY / 2..MANY));
        run(connection, &line, &list(MANY / 2, "2"));
        run(connection, "HLEN thousand", ":500");
    });
}

#[test]
fn half_of_a_thousand_fields_expires() {
    on_connection(|connection| {
        set_many_fields(connection, "half");
        let rest = names(MANY / 2..MANY);
        let line = format!("HEXPIREAT half {END} {rest}");
        run(connection, &line, &list(MANY / 2, "1"));
        let line = format!("HPEXPIRE half 50 {}", names(0..MANY / 2));
        run(connection, &line, &list(MANY / 2, "1"));
        wait_for(connection, "HEXISTS half f0", ":0");
        wait_for(connection, "HLEN half", ":500");
        run(
            connection,
            &format!("HEXPIRETIME half {rest}"),
            &list(MANY / 2, END),
        );
    });
}

#[test]
fn expiry_stays_when_a_hash_grows() {
    on_connection(|connection| {
        run(connection, "HSET grows a 1 b 2 c 3", ":3");
        let line = format!("HEXPIREAT grows {END} FIELDS 2 a b");
        run(connection, &line, "*2 :1 :1");
        set_many_fields(connection, "grows");
        expect_ends(connection, "grows", "end end -1");
        run(connection, "HMGET grows a f7", "*2 $1 1 $1 7");
    });
}

#[test]
fn values_over_128_bytes() {
    on_connection(|connection| {
        for size in [128, 129, 5000] {
            let key = format!("long-{size}");
            let value = "v".repeat(size);
            run(connection, &format!("HSET {key} a 1 b 2 c {value}"), ":3");
            let line = format!("HEXPIREAT {key} {END} FIELDS 2 a c");
            run(connection, &line, "*2 :1 :1");
            run(connection, &format!("HSET {key} b {value}"), ":0");
            expect_ends(connection, &key, "end -1 end");
            for field in ["b", "c"] {
                let get = request(&[b"HGET", key.as_bytes(), field.as_bytes()]);
                exchange(connection, &get, &bulk(value.as_bytes()));
            }
            run(connection, &format!("HSET {key} c {value}"), ":0");
            expect_ends(connection, &key, "end -1 -1");
            run(
                connection,
                &format!("HPEXPIRE {key} 20 FIELDS 1 c"),
                "*1 :1",
            );
            wait_for(connection, &format!("HEXISTS {key} c"), ":0");
            run(connection, &format!("HSTRLEN {key} c"), ":0");
            run(connection, &format!("HSTRLEN {key} b"), &format!(":{size}"));
        }
    });
}
