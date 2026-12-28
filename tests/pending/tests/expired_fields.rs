use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, hgetall, on_connection, request};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn run(connection: &mut Connection, line: &str, reply: &str) {
    println!("{line}");
    send(connection, line);
    connection.expect_reply(format!("{}\r\n", reply.replace(' ', "\r\n")).as_bytes());
}

fn wait_for(connection: &mut Connection, line: &str, reply: &str) {
    let start = Instant::now();
    loop {
        send(connection, line);
        let mut received = Vec::new();
        while !received.ends_with(b"\r\n") {
            received.extend(connection.receive_exactly(1));
        }
        if received == format!("{reply}\r\n").as_bytes() {
            return;
        }
        assert!(start.elapsed() < LIMIT, "{line} is never {reply}");
        sleep(PAUSE);
    }
}

fn expire(connection: &mut Connection, key: &str, fields: &[&str]) {
    let names = fields.join(" ");
    let line = format!("HPEXPIRE {key} 20 FIELDS {} {names}", fields.len());
    run(
        connection,
        &line,
        &format!("*{}{}", fields.len(), " :1".repeat(fields.len())),
    );
    for field in fields {
        wait_for(connection, &format!("HEXISTS {key} {field}"), ":0");
    }
}

fn some_expired(key: &str, steps: &[(&str, &str)]) {
    on_connection(|connection| {
        run(connection, &format!("HSET {key} a 1 b 2 c 3"), ":3");
        run(
            connection,
            &format!("HEXPIRE {key} 5000 FIELDS 1 c"),
            "*1 :1",
        );
        expire(connection, key, &["a", "b"]);
        for (line, reply) in steps {
            run(connection, line, reply);
        }
    });
}

fn all_expired(connection: &mut Connection, key: &str) {
    run(connection, &format!("HSET {key} a 1 b 2"), ":2");
    expire(connection, key, &["a", "b"]);
}

#[test]
fn hget_and_hmget() {
    some_expired(
        "get",
        &[
            ("HGET get a", "$-1"),
            ("HGET get c", "$1 3"),
            ("HMGET get a c b", "*3 $-1 $1 3 $-1"),
        ],
    );
}

#[test]
fn hgetall_hkeys_and_hvals() {
    some_expired(
        "all",
        &[
            ("HGETALL all", "*2 $1 c $1 3"),
            ("HKEYS all", "*1 $1 c"),
            ("HVALS all", "*1 $1 3"),
        ],
    );
}

#[test]
fn hexists_and_hstrlen() {
    some_expired(
        "exists",
        &[
            ("HEXISTS exists b", ":0"),
            ("HEXISTS exists c", ":1"),
            ("HSTRLEN exists a", ":0"),
            ("HSTRLEN exists c", ":1"),
        ],
    );
}

#[test]
fn hscan() {
    some_expired(
        "scan",
        &[
            ("HSCAN scan 0", "*2 $1 0 *2 $1 c $1 3"),
            ("HSCAN scan 0 NOVALUES", "*2 $1 0 *1 $1 c"),
            ("HSCAN scan 0 MATCH a", "*2 $1 0 *0"),
        ],
    );
}

#[test]
fn hrandfield() {
    some_expired(
        "random",
        &[
            ("HRANDFIELD random", "$1 c"),
            ("HRANDFIELD random 1", "*1 $1 c"),
            ("HRANDFIELD random 5", "*1 $1 c"),
            ("HRANDFIELD random -3", "*3 $1 c $1 c $1 c"),
            ("HRANDFIELD random 5 WITHVALUES", "*2 $1 c $1 3"),
        ],
    );
}

#[test]
fn hdel_and_hgetdel() {
    some_expired(
        "del",
        &[
            ("HDEL del a", ":0"),
            ("HGETDEL del FIELDS 2 b c", "*2 $-1 $1 3"),
            ("HGETALL del", "*0"),
        ],
    );
}

#[test]
fn commands_for_the_expiry() {
    some_expired(
        "expiry",
        &[
            ("HTTL expiry FIELDS 2 a b", "*2 :-2 :-2"),
            ("HPTTL expiry FIELDS 1 a", "*1 :-2"),
            ("HEXPIRETIME expiry FIELDS 1 a", "*1 :-2"),
            ("HPEXPIRETIME expiry FIELDS 1 a", "*1 :-2"),
            ("HPERSIST expiry FIELDS 2 a c", "*2 :-2 :1"),
            ("HEXPIRE expiry 5000 FIELDS 2 a c", "*2 :-2 :1"),
            ("HEXPIRE expiry 5000 NX FIELDS 1 b", "*1 :-2"),
            ("HEXPIRE expiry 0 FIELDS 1 b", "*1 :-2"),
            ("HGETALL expiry", "*2 $1 c $1 3"),
        ],
    );
}

#[test]
fn hincrby_starts_again_from_zero() {
    some_expired(
        "number",
        &[
            ("HINCRBY number a 5", ":5"),
            ("HINCRBYFLOAT number b 1.5", "$3 1.5"),
            ("HTTL number FIELDS 2 a b", "*2 :-1 :-1"),
            ("HLEN number", ":3"),
        ],
    );
}

#[test]
fn hset_and_hsetnx_write_a_new_field() {
    some_expired(
        "write",
        &[
            ("HSETNX write a 5", ":1"),
            ("HSET write b 6 c 7", ":1"),
            ("HMGET write a b c", "*3 $1 5 $1 6 $1 7"),
            ("HTTL write FIELDS 3 a b c", "*3 :-1 :-1 :-1"),
            ("HLEN write", ":3"),
        ],
    );
}

#[test]
fn hlen_counts_only_what_is_left_in_the_end() {
    on_connection(|connection| {
        run(connection, "HSET length a 1 b 2 c 3", ":3");
        expire(connection, "length", &["a", "b"]);
        wait_for(connection, "HLEN length", ":1");
        hgetall(connection, b"length", &[("c", "3")]);
    });
}

#[test]
fn reading_when_all_fields_have_expired() {
    on_connection(|connection| {
        all_expired(connection, "empty");
        for (line, reply) in [
            ("HGET empty a", "$-1"),
            ("HMGET empty a b", "*2 $-1 $-1"),
            ("HGETALL empty", "*0"),
            ("HKEYS empty", "*0"),
            ("HVALS empty", "*0"),
            ("HSCAN empty 0", "*2 $1 0 *0"),
            ("HRANDFIELD empty", "$-1"),
            ("HRANDFIELD empty 3", "*0"),
            ("HDEL empty a", ":0"),
        ] {
            run(connection, line, reply);
        }
    });
}

#[test]
fn key_is_gone_after_the_last_field() {
    on_connection(|connection| {
        all_expired(connection, "last");
        wait_for(connection, "EXISTS last", ":0");
        run(connection, "TYPE last", "+none");
        run(connection, "TTL last", ":-2");
        run(connection, "HLEN last", ":0");
        run(connection, "COPY last last-copy", ":0");
        run(connection, "EXISTS last-copy", ":0");
        run(connection, "DEL last", ":0");
        run(connection, "SET last value NX", "+OK");
    });
}

#[test]
fn key_with_an_expiry_is_gone_after_the_last_field() {
    on_connection(|connection| {
        run(connection, "HSET timed a 1", ":1");
        run(connection, "EXPIRE timed 5000", ":1");
        expire(connection, "timed", &["a"]);
        wait_for(connection, "TTL timed", ":-2");
        run(connection, "HSET timed a 1", ":1");
        run(connection, "TTL timed", ":-1");
        run(connection, "HTTL timed FIELDS 1 a", "*1 :-1");
    });
}

#[test]
fn hash_can_be_written_after_all_fields_have_expired() {
    on_connection(|connection| {
        all_expired(connection, "again");
        run(connection, "HSET again a 3", ":1");
        run(connection, "HGETALL again", "*2 $1 a $1 3");
        run(connection, "HTTL again FIELDS 2 a b", "*2 :-1 :-2");
        wait_for(connection, "HLEN again", ":1");
        run(connection, "EXISTS again", ":1");
    });
}
