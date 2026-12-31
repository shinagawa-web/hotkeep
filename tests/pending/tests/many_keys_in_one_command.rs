use support::{Connection, MISSING, array, bulk, exchange, request, start_cluster, start_server};

const KEYS: usize = 40_000;
const AT_ONCE: usize = 1000;
const STEP: usize = 7;
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";

fn key(number: usize) -> Vec<u8> {
    format!("{{tag}}:{number}").into_bytes()
}

fn value(number: usize) -> Vec<u8> {
    format!("value-{number}").into_bytes()
}

fn fill(connection: &mut Connection) {
    let numbers: Vec<_> = (0..KEYS).collect();
    for numbers in numbers.chunks(AT_ONCE) {
        let pairs = numbers
            .iter()
            .flat_map(|number| [key(*number), value(*number)]);
        run_with(connection, b"MSET", &pairs.collect::<Vec<_>>(), b"+OK\r\n");
    }
}

fn run_with(connection: &mut Connection, name: &[u8], words: &[Vec<u8>], reply: &[u8]) {
    let words = words.iter().map(|word| &word[..]);
    let words: Vec<_> = [name].into_iter().chain(words).collect();
    exchange(connection, &request(&words), reply);
}

fn expect_all(connection: &mut Connection, is_there: impl Fn(usize) -> bool) {
    let numbers: Vec<_> = (0..KEYS + AT_ONCE).collect();
    for numbers in numbers.chunks(AT_ONCE) {
        let keys: Vec<_> = numbers.iter().map(|number| key(*number)).collect();
        let replies = numbers.iter().map(|number| match is_there(*number) {
            true => bulk(&value(*number)),
            false => MISSING.to_vec(),
        });
        let mut reply = format!("*{}\r\n", numbers.len()).into_bytes();
        reply.extend(replies.flatten());
        run_with(connection, b"MGET", &keys, &reply);
    }
}

fn delete(connection: &mut Connection, name: &[u8], numbers: &[usize]) {
    for numbers in numbers.chunks(AT_ONCE) {
        let keys = numbers.iter().map(|number| key(*number));
        let twice = numbers.iter().take(3).map(|number| key(*number));
        let missing = (KEYS..KEYS + 3).map(key);
        let keys: Vec<_> = keys.chain(twice).chain(missing).collect();
        let reply = format!(":{}\r\n", numbers.len());
        run_with(connection, name, &keys, reply.as_bytes());
    }
}

fn check_deletes(connection: &mut Connection) {
    fill(connection);
    expect_all(connection, |number| number < KEYS);
    let first: Vec<_> = (0..KEYS).step_by(STEP).collect();
    delete(connection, b"DEL", &first);
    let is_left = |number: usize| number < KEYS && !number.is_multiple_of(STEP);
    expect_all(connection, is_left);
    let left: Vec<_> = (0..KEYS).rev().filter(|number| is_left(*number)).collect();
    let (removed, kept) = left.split_at(left.len() - 10);
    delete(connection, b"UNLINK", removed);
    let last = kept[0];
    expect_all(connection, |number| number <= last && is_left(number));
    delete(connection, b"DEL", kept);
    expect_all(connection, |_| false);
}

#[test]
fn many_keys_are_deleted_by_each_command() {
    let server = start_server();
    check_deletes(&mut server.connect("deletes: "));
}

#[test]
fn many_keys_of_one_slot_are_deleted_by_each_command() {
    let server = start_cluster(1).remove(0);
    check_deletes(&mut server.connect("deletes in a slot: "));
}

#[test]
fn other_kinds_are_missing_among_many_keys_of_one_slot() {
    let server = start_cluster(1).remove(0);
    let mut connection = server.connect("kinds: ");
    fill(&mut connection);
    let list = key(KEYS);
    exchange(
        &mut connection,
        &request(&[b"RPUSH", &list, b"a"]),
        b":1\r\n",
    );
    exchange(&mut connection, &request(&[b"GET", &list]), WRONG_TYPE);
    let keys = [key(1), list, key(2), key(1)];
    let reply = [
        bulk(&value(1)),
        MISSING.to_vec(),
        bulk(&value(2)),
        bulk(&value(1)),
    ];
    let reply = [&b"*4\r\n"[..], &reply.concat()].concat();
    run_with(&mut connection, b"MGET", &keys, &reply);
    let present = [value(1), value(2)];
    run_with(
        &mut connection,
        b"MGET",
        &[key(1), key(2)],
        &array(&present),
    );
}
