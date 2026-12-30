use std::sync::Once;
use support::{Connection, OK, exchange, key, on_connection, request};

const FILLING: usize = 100_000;
const BATCH: usize = 1000;
const KEYS: usize = 3000;

static FILLED: Once = Once::new();

fn command(name: &str, words: &[Vec<u8>]) -> Vec<u8> {
    let words = words.iter().map(Vec::as_slice);
    let all: Vec<_> = [name.as_bytes()].into_iter().chain(words).collect();
    request(&all)
}

fn keys(name: &str, numbers: impl Iterator<Item = usize>) -> Vec<Vec<u8>> {
    numbers.map(|number| key(name, number)).collect()
}

fn set_all(connection: &mut Connection, keys: &[Vec<u8>]) {
    for keys in keys.chunks(BATCH) {
        let pairs: Vec<_> = keys
            .iter()
            .flat_map(|key| [key.clone(), key.clone()])
            .collect();
        exchange(connection, &command("MSET", &pairs), OK);
    }
}

fn among_many(exchanges: impl FnOnce(&mut Connection)) {
    on_connection(|connection| {
        FILLED.call_once(|| set_all(connection, &keys("among-many", 0..FILLING)));
        exchanges(connection);
    });
}

fn count(connection: &mut Connection, name: &str, keys: &[Vec<u8>], expected: usize) {
    let reply = format!(":{expected}\r\n");
    exchange(connection, &command(name, keys), reply.as_bytes());
}

fn remove_every_third(name: &str) {
    among_many(|connection| {
        let all = keys(name, 0..KEYS);
        let removed = keys(name, (0..KEYS).step_by(3));
        let twice = [&removed[..], &removed[..]].concat();
        set_all(connection, &all);
        count(connection, name, &twice, removed.len());
        count(connection, "EXISTS", &all, KEYS - removed.len());
        count(connection, "EXISTS", &removed, 0);
        count(connection, name, &all, KEYS - removed.len());
        count(connection, "EXISTS", &all, 0);
    });
}

#[test]
fn del() {
    remove_every_third("DEL");
}

#[test]
fn unlink() {
    remove_every_third("UNLINK");
}

#[test]
fn pfcount() {
    among_many(|connection| {
        let all = keys("counted", 0..KEYS);
        for (number, key) in all.iter().step_by(2).enumerate() {
            let element = format!("element-{}", number % 5).into_bytes();
            exchange(
                connection,
                &command("PFADD", &[key.clone(), element]),
                b":1\r\n",
            );
        }
        count(connection, "PFCOUNT", &all, 5);
        let missing = keys("not-counted", 0..KEYS);
        count(connection, "PFCOUNT", &missing, 0);
    });
}

#[test]
fn pfmerge() {
    among_many(|connection| {
        let sources = keys("merged", 0..KEYS / 10);
        for (number, key) in sources.iter().enumerate() {
            let element = format!("element-{}", number % 7).into_bytes();
            exchange(
                connection,
                &command("PFADD", &[key.clone(), element]),
                b":1\r\n",
            );
        }
        let target = b"merged-target".to_vec();
        let words = [std::slice::from_ref(&target), &sources[..]].concat();
        exchange(connection, &command("PFMERGE", &words), OK);
        count(connection, "PFCOUNT", &[target], 7);
    });
}
