use std::sync::Once;
use std::thread::sleep;
use std::time::Duration;
use support::{Connection, MISSING, OK, bulk, exchange, key, on_connection, request, run};

const FILLING: usize = 100_000;
const BATCH: usize = 1000;
const KEYS: usize = 3000;
const TOGETHER: usize = 50;
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";

static FILLED: Once = Once::new();

fn among_many(exchanges: impl FnOnce(&mut Connection)) {
    on_connection(|connection| {
        FILLED.call_once(|| set_together(connection, "filling", FILLING, BATCH));
        exchanges(connection);
    });
}

fn keys(name: &str, numbers: impl Iterator<Item = usize>) -> Vec<Vec<u8>> {
    numbers.map(|number| key(name, number)).collect()
}

fn command(name: &str, words: &[impl AsRef<[u8]>]) -> Vec<u8> {
    let mut all = vec![name.as_bytes()];
    all.extend(words.iter().map(AsRef::as_ref));
    request(&all)
}

fn count(connection: &mut Connection, name: &str, keys: &[Vec<u8>], expected: usize) {
    let reply = format!(":{expected}\r\n");
    exchange(connection, &command(name, keys), reply.as_bytes());
}

fn mget(connection: &mut Connection, keys: &[Vec<u8>], is_there: impl Fn(usize) -> bool) {
    let mut reply = format!("*{}\r\n", keys.len()).into_bytes();
    for (position, key) in keys.iter().enumerate() {
        reply.extend(match is_there(position) {
            true => bulk(key),
            false => MISSING.to_vec(),
        });
    }
    exchange(connection, &command("MGET", keys), &reply);
}

fn set_together(connection: &mut Connection, name: &str, count: usize, together: usize) {
    for start in (0..count).step_by(together) {
        let keys = keys(name, start..count.min(start + together));
        let pairs: Vec<_> = keys.iter().flat_map(|key| [key, key]).collect();
        exchange(connection, &command("MSET", &pairs), OK);
    }
}

fn pipeline(connection: &mut Connection, name: &str, commands: &[(&str, &[u8])]) {
    let mut requests = Vec::new();
    let mut replies = Vec::new();
    for number in 0..KEYS {
        for (line, reply) in commands {
            let line = line.replace("KEY", &format!("{name}:{number}"));
            let words: Vec<_> = line.split(' ').collect();
            requests.extend(command(words[0], &words[1..]));
            replies.extend_from_slice(reply);
        }
        if number % TOGETHER == TOGETHER - 1 {
            exchange(connection, &requests, &replies);
            requests.clear();
            replies.clear();
        }
    }
}

#[test]
fn mget_after_mset() {
    among_many(|connection| {
        set_together(connection, "read", KEYS, TOGETHER);
        for start in (0..KEYS).step_by(TOGETHER) {
            let numbers = start..start + TOGETHER;
            let keys = keys("read", numbers.flat_map(|number| [number, KEYS + number]));
            mget(connection, &keys, |position| position % 2 == 0);
        }
        let all = keys("read", 0..KEYS + TOGETHER);
        mget(connection, &all, |position| position < KEYS);
    });
}

#[test]
fn mget_of_other_types_and_the_same_key() {
    among_many(|connection| {
        run(connection, "SET types:0 types:0", OK);
        run(connection, "HSET types:1 field value", b":1\r\n");
        run(connection, "RPUSH types:2 value", b":1\r\n");
        let keys = keys("types", (0..TOGETHER).map(|number| number % 4));
        mget(connection, &keys, |position| position % 4 == 0);
        count(connection, "EXISTS", &keys, 38);
    });
}

#[test]
fn mset_of_present_keys() {
    among_many(|connection| {
        let keys = keys("again", 0..TOGETHER);
        let first: Vec<_> = keys.iter().flat_map(|key| [key, &keys[0]]).collect();
        exchange(connection, &command("MSET", &first), OK);
        run(connection, "DEL again:7", b":1\r\n");
        run(connection, "RPUSH again:7 value", b":1\r\n");
        let twice = first.iter().copied();
        let twice: Vec<_> = twice
            .chain(keys.iter().flat_map(|key| [key, key]))
            .collect();
        exchange(connection, &command("MSETNX", &twice), b":0\r\n");
        run(connection, "TYPE again:7", b"+list\r\n");
        exchange(connection, &command("MSET", &twice), OK);
        mget(connection, &keys, |_| true);
    });
}

#[test]
fn exists_of_present_missing_and_repeated_keys() {
    among_many(|connection| {
        set_together(connection, "there", KEYS, TOGETHER);
        for start in (0..KEYS).step_by(TOGETHER) {
            let numbers = start..start + TOGETHER;
            let numbers = numbers.flat_map(|number| [number, KEYS + number, number]);
            let keys = keys("there", numbers);
            count(connection, "EXISTS", &keys, 2 * TOGETHER);
            count(connection, "TOUCH", &keys, 2 * TOGETHER);
        }
    });
}

#[test]
fn del_of_present_missing_and_repeated_keys() {
    among_many(|connection| {
        set_together(connection, "gone", KEYS, TOGETHER);
        for (name, start) in [("DEL", 0), ("UNLINK", 1)] {
            for first in (start..KEYS).step_by(3 * TOGETHER) {
                let numbers = (first..first + 3 * TOGETHER).step_by(3);
                let numbers = numbers.flat_map(|number| [number, KEYS + number, number]);
                count(connection, name, &keys("gone", numbers), TOGETHER);
            }
        }
        let all = keys("gone", 0..KEYS);
        mget(connection, &all, |position| position % 3 == 2);
        count(connection, "EXISTS", &all, KEYS / 3);
        count(connection, "DEL", &all, KEYS / 3);
        count(connection, "EXISTS", &all, 0);
    });
}

#[test]
fn expired_keys_among_present_ones() {
    among_many(|connection| {
        let keys = keys("short", 0..TOGETHER);
        for (position, key) in keys.iter().enumerate() {
            let expiry = ["1", "1000000"][position % 2];
            let words = [key, key, b"PX".as_slice(), expiry.as_bytes()];
            exchange(connection, &command("SET", &words), OK);
        }
        sleep(Duration::from_millis(20));
        mget(connection, &keys, |position| position % 2 == 1);
        count(connection, "EXISTS", &keys, TOGETHER / 2);
        count(connection, "DEL", &keys, TOGETHER / 2);
        mget(connection, &keys, |_| false);
    });
}

#[test]
fn pipeline_with_hashes() {
    among_many(|connection| {
        let commands: [(&str, &[u8]); 7] = [
            ("HSET KEY one 1 two 2", b":2\r\n"),
            ("HGET KEY two", b"$1\r\n2\r\n"),
            ("HINCRBY KEY one 5", b":6\r\n"),
            ("HMGET KEY one none", b"*2\r\n$1\r\n6\r\n$-1\r\n"),
            ("HDEL KEY one", b":1\r\n"),
            ("GET KEY", WRONG_TYPE),
            ("HGETALL KEY", b"*2\r\n$3\r\ntwo\r\n$1\r\n2\r\n"),
        ];
        pipeline(connection, "hash", &commands);
        pipeline(connection, "hash", &[("HLEN KEY", b":1\r\n")]);
        pipeline(connection, "hash", &[("HDEL KEY two", b":1\r\n")]);
        count(connection, "EXISTS", &keys("hash", 0..KEYS), 0);
    });
}

#[test]
fn pipeline_with_lists() {
    among_many(|connection| {
        let commands: [(&str, &[u8]); 5] = [
            ("RPUSH KEY one two", b":2\r\n"),
            ("LPUSH KEY zero", b":3\r\n"),
            ("LRANGE KEY 0 1", b"*2\r\n$4\r\nzero\r\n$3\r\none\r\n"),
            ("RPOP KEY", b"$3\r\ntwo\r\n"),
            ("HGET KEY one", WRONG_TYPE),
        ];
        pipeline(connection, "list", &commands);
        pipeline(connection, "list", &[("LLEN KEY", b":2\r\n")]);
        let pops: [(&str, &[u8]); 2] = [
            ("LPOP KEY", b"$4\r\nzero\r\n"),
            ("LPOP KEY", b"$3\r\none\r\n"),
        ];
        pipeline(connection, "list", &pops);
        count(connection, "EXISTS", &keys("list", 0..KEYS), 0);
    });
}
