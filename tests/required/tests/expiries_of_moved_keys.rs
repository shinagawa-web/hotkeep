use std::collections::BTreeMap;
use std::ops::Range;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, bulk, count_present, exchange, key, request, run, start_cluster,
    start_server, start_server_with,
};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const ONE: &[u8] = b":1\r\n";
const BATCH: usize = 200;
const KEYS: usize = 6000;
const KINDS: usize = 3;
const LONG: usize = 1;
const SHORT: usize = 2;

fn send_all(connection: &mut Connection, steps: Vec<(Vec<u8>, Vec<u8>)>) {
    for batch in steps.chunks(BATCH) {
        let (requests, replies): (Vec<_>, Vec<_>) = batch.iter().cloned().unzip();
        exchange(connection, &requests.concat(), &replies.concat());
    }
}

fn value(name: &str, number: usize) -> Vec<u8> {
    [b"value of ".to_vec(), key(name, number)].concat()
}

fn fill(connection: &mut Connection, name: &str, numbers: Range<usize>) {
    let set = |number: usize| {
        let (key, value) = (key(name, number), value(name, number));
        let short = (600 + number % 200).to_string();
        let mut words: Vec<&[u8]> = vec![b"SET", &key, &value];
        match number % KINDS {
            LONG => words.extend([&b"EX"[..], b"5000"]),
            SHORT => words.extend([b"PX", short.as_bytes()]),
            _ => {}
        }
        (request(&words), OK.to_vec())
    };
    send_all(connection, numbers.map(set).collect());
}

fn mixed(count: usize) -> impl Iterator<Item = usize> {
    (0..count)
        .map(move |number| number * 7919 % count)
        .filter(|number| number % KINDS != SHORT)
}

fn remove(connection: &mut Connection, name: &str, numbers: impl Iterator<Item = usize>) {
    let remove = |number| (request(&[b"DEL", &key(name, number)]), ONE.to_vec());
    send_all(connection, numbers.map(remove).collect());
}

fn information(connection: &mut Connection, section: &str) -> String {
    connection.send(&request(&[b"INFO", section.as_bytes()]));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn number_after(text: &str, name: &str) -> usize {
    let (_, rest) = text.split_once(name).unwrap_or_default();
    let digits = rest.split(|sign: char| !sign.is_ascii_digit()).next();
    digits.unwrap().parse().unwrap_or(0)
}

fn wait_for_counts(connection: &mut Connection, database: usize, keys: usize, expiries: usize) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let text = information(connection, "keyspace");
        let (_, line) = text
            .split_once(&format!("db{database}:"))
            .unwrap_or_default();
        let found = (number_after(line, "keys="), number_after(line, "expires="));
        if found == (keys, expiries) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "database {database} has {found:?} keys and expiries, not {keys} and {expiries}"
        );
        sleep(PAUSE);
    }
    run(connection, "DBSIZE", format!(":{keys}\r\n").as_bytes());
}

fn expect_left(connection: &mut Connection, database: usize, left: &BTreeMap<Vec<u8>, Vec<u8>>) {
    let long = left.keys().filter(|key| is_long(key)).count();
    wait_for_counts(connection, database, left.len(), long);
    let get = |(key, value): (&Vec<u8>, &Vec<u8>)| (request(&[b"GET", key]), bulk(value));
    send_all(connection, left.iter().map(get).collect());
}

fn is_long(key: &[u8]) -> bool {
    let digits = key.rsplit(|byte| *byte == b':').next().unwrap();
    let number: usize = String::from_utf8_lossy(digits).parse().unwrap();
    number % KINDS == LONG
}

fn lasting(name: &str, numbers: impl Iterator<Item = usize>) -> BTreeMap<Vec<u8>, Vec<u8>> {
    let lasting = numbers.filter(|number| number % KINDS != SHORT);
    lasting
        .map(|number| (key(name, number), value(name, number)))
        .collect()
}

#[test]
fn keys_of_one_slot_removed_in_mixed_order() {
    const COUNT: usize = 1500;
    let servers = start_cluster(1);
    let mut connection = servers[0].connect("");
    let name = "{slot}";
    fill(&mut connection, name, 0..COUNT);
    remove(&mut connection, name, mixed(COUNT).take(COUNT / 2));
    fill(&mut connection, name, COUNT..COUNT + 300);
    let left = mixed(COUNT).skip(COUNT / 2).chain(COUNT..COUNT + 300);
    expect_left(&mut connection, 0, &lasting(name, left));
}

#[test]
fn keys_removed_in_mixed_order() {
    let server = start_server();
    let mut connection = server.connect("");
    fill(&mut connection, "key", 0..KEYS);
    remove(&mut connection, "key", mixed(KEYS).take(KEYS / 2));
    let left = lasting("key", mixed(KEYS).skip(KEYS / 2));
    expect_left(&mut connection, 0, &left);
}

#[test]
fn keys_removed_before_and_after_a_swap() {
    let server = start_server();
    let mut connection = server.connect("");
    fill(&mut connection, "first", 0..KEYS);
    run(&mut connection, "SELECT 1", OK);
    fill(&mut connection, "second", 0..KEYS / 2);
    remove(&mut connection, "second", mixed(KEYS / 2).take(KEYS / 8));
    run(&mut connection, "SWAPDB 0 1", OK);
    remove(&mut connection, "first", mixed(KEYS).take(KEYS / 2));
    let left = lasting("first", mixed(KEYS).skip(KEYS / 2));
    expect_left(&mut connection, 1, &left);
    run(&mut connection, "SELECT 0", OK);
    let left = lasting("second", mixed(KEYS / 2).skip(KEYS / 8));
    expect_left(&mut connection, 0, &left);
}

#[test]
fn new_keys_after_flushall() {
    let server = start_server();
    let mut connection = server.connect("");
    fill(&mut connection, "old", 0..KEYS);
    remove(&mut connection, "old", mixed(KEYS).take(KEYS / 4));
    run(&mut connection, "FLUSHALL", OK);
    fill(&mut connection, "new", 0..KEYS);
    remove(&mut connection, "new", mixed(KEYS).take(KEYS / 4));
    let left = lasting("new", mixed(KEYS).skip(KEYS / 4));
    expect_left(&mut connection, 0, &left);
    exchange(&mut connection, &request(&[b"GET", b"old:0"]), MISSING);
}

#[test]
fn evicted_keys() {
    const COUNT: usize = 15_000;
    let server = start_server_with(&[], &[("MAX_MEMORY", "8mb")]);
    let mut connection = server.connect("");
    let text = [b'v'; 1000];
    let set = |number: usize| {
        let key = key("key", number);
        let mut words: Vec<&[u8]> = vec![b"SET", &key, &text];
        if number < COUNT / 2 || number.is_multiple_of(2) {
            words.extend([&b"PX"[..], b"2000"]);
        }
        (request(&words), OK.to_vec())
    };
    send_all(&mut connection, (0..COUNT).map(set).collect());
    run(&mut connection, "CONFIG SET maxmemory 0", OK);
    let present = |connection: &mut Connection| count_present(connection, "key", 0..COUNT);
    let deadline = Instant::now() + LIMIT;
    while number_after(&information(&mut connection, "keyspace"), "expires=") > 0 {
        assert!(Instant::now() < deadline, "keys that ran out are left");
        sleep(PAUSE);
    }
    let left = present(&mut connection);
    assert!((1..=COUNT / 4).contains(&left), "{left} keys are left");
    wait_for_counts(&mut connection, 0, left, 0);
    let statistics = information(&mut connection, "stats");
    let evicted = number_after(&statistics, "\nevicted_keys:");
    let expired = number_after(&statistics, "\nexpired_keys:");
    assert!(evicted > 0, "no key was evicted");
    assert_eq!(evicted + expired + left, COUNT, "{evicted} were evicted");
}

#[test]
fn renamed_keys() {
    const COUNT: usize = 1500;
    let servers = start_cluster(1);
    let mut connection = servers[0].connect("");
    let (old, new) = ("{slot}old", "{slot}new");
    fill(&mut connection, old, 0..COUNT);
    fill(&mut connection, new, 0..COUNT / 2);
    let rename = |number| {
        let words = [&b"RENAME"[..], &key(old, number), &key(new, number)];
        (request(&words), OK.to_vec())
    };
    send_all(&mut connection, mixed(COUNT).map(rename).collect());
    let shorten = |number| {
        let words = [&b"PEXPIRE"[..], &key(new, number), b"300"];
        (request(&words), ONE.to_vec())
    };
    let shortened = mixed(COUNT).take(COUNT / 4);
    send_all(&mut connection, shortened.map(shorten).collect());
    let again = |number| {
        let words = [&b"RENAME"[..], &key(new, number), &key(old, number)];
        (request(&words), OK.to_vec())
    };
    let kept = || mixed(COUNT).skip(COUNT / 4);
    send_all(&mut connection, kept().step_by(2).map(again).collect());
    let place = |(place, number)| {
        let name = [old, new][place % 2];
        (key(name, number), value(old, number))
    };
    let left = kept().enumerate().map(place).collect();
    expect_left(&mut connection, 0, &left);
}
