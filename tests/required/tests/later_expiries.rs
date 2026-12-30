use std::collections::{BTreeMap, BTreeSet};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use support::{
    Connection, OK, bulk, exchange, key, request, run, start_cluster, start_server,
    start_server_with,
};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const ONE: &[u8] = b":1\r\n";
const ZERO: &[u8] = b":0\r\n";
const GONE: i64 = -2;
const BATCH: usize = 200;
const COUNT: usize = 1500;
const KEYS: usize = 4000;
const FIRST: i64 = 800;
const SOON: i64 = 100;
const LATER: i64 = 1_500_000;
const FARTHEST: i64 = 2_097_151;
const LAST_TIME: i64 = (1 << 42) - 1;

type Times = BTreeMap<Vec<u8>, i64>;
type Step = (Vec<u8>, Vec<u8>);

fn clock() -> i64 {
    UNIX_EPOCH.elapsed().unwrap().as_millis() as i64
}

fn wait_until(time: i64) {
    let time = UNIX_EPOCH + Duration::from_millis(time as u64);
    sleep(time.duration_since(SystemTime::now()).unwrap_or_default());
}

fn send_all(connection: &mut Connection, steps: impl IntoIterator<Item = Step>) {
    let steps: Vec<_> = steps.into_iter().collect();
    for batch in steps.chunks(BATCH) {
        let (requests, replies): (Vec<_>, Vec<_>) = batch.iter().cloned().unzip();
        exchange(connection, &requests.concat(), &replies.concat());
    }
}

fn number(value: i64) -> Vec<u8> {
    format!(":{value}\r\n").into_bytes()
}

fn set(key: &[u8], option: &str, time: i64) -> Step {
    let time = time.to_string();
    let words = [b"SET", key, key, option.as_bytes(), time.as_bytes()];
    (request(&words), OK.to_vec())
}

fn expire(name: &str, key: &[u8], time: i64, reply: &[u8]) -> Step {
    let words = [name.as_bytes(), key, time.to_string().as_bytes()].map(<[u8]>::to_vec);
    let words: Vec<_> = words.iter().map(Vec::as_slice).collect();
    (request(&words), reply.to_vec())
}

fn make_later(key: &[u8], way: usize, time: i64) -> Step {
    let digits = time.to_string();
    match way % 3 {
        0 => expire("PEXPIREAT", key, time, ONE),
        1 => set(key, "PXAT", time),
        _ => {
            let words = [b"GETEX", key, b"PXAT", digits.as_bytes()];
            (request(&words), bulk(key))
        }
    }
}

fn fill(connection: &mut Connection, name: &str, count: usize) -> Times {
    let start = clock() + LATER;
    let mut steps = Vec::new();
    let mut left = Times::new();
    for place in 0..count {
        let key = key(name, place);
        if place % 4 == 3 {
            steps.extend([set(&key, "PX", SOON), set(&key, "PX", FIRST)]);
            continue;
        }
        let time = start + (place * 7919 % count) as i64;
        steps.extend([set(&key, "PX", FIRST), make_later(&key, place, time)]);
        left.insert(key, time);
    }
    send_all(connection, steps);
    left
}

fn mixed(times: &Times) -> Vec<Vec<u8>> {
    let keys: Vec<_> = times.keys().cloned().collect();
    let count = keys.len();
    let place = |place: usize| keys[place * 7919 % count].clone();
    (0..count).map(place).collect()
}

fn remove(connection: &mut Connection, times: &mut Times, count: usize) {
    let keys: BTreeSet<_> = mixed(times).into_iter().take(count).collect();
    times.retain(|key, _| !keys.contains(key));
    let delete = |key: &Vec<u8>| (request(&[b"DEL", key]), ONE.to_vec());
    send_all(connection, keys.iter().map(delete));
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

fn counts(connection: &mut Connection, database: usize) -> (usize, usize) {
    let text = information(connection, "keyspace");
    let name = format!("db{database}:");
    let (_, line) = text.split_once(&name).unwrap_or_default();
    (number_after(line, "keys="), number_after(line, "expires="))
}

fn wait_for_count(connection: &mut Connection, database: usize, count: usize) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let found = counts(connection, database);
        if found == (count, count) {
            break;
        }
        assert!(
            found.0 >= count && Instant::now() < deadline,
            "database {database} has {found:?} keys and expiries, not {count} of both"
        );
        sleep(PAUSE);
    }
    run(connection, "DBSIZE", &number(count as i64));
}

fn expect_times(connection: &mut Connection, times: &Times) {
    let ask = |(key, time): (&Vec<u8>, &i64)| (request(&[b"PEXPIRETIME", key]), number(*time));
    send_all(connection, times.iter().map(ask));
}

fn expect_left(connection: &mut Connection, database: usize, times: &Times) {
    wait_for_count(connection, database, times.len());
    expect_times(connection, times);
}

fn end_all(connection: &mut Connection, database: usize, times: &Times) {
    let end = |key: Vec<u8>| expire("PEXPIRE", &key, SOON, ONE);
    send_all(connection, mixed(times).into_iter().map(end));
    wait_for_count(connection, database, 0);
}

#[test]
fn deleted_after_a_later_time() {
    let servers = start_cluster(1);
    let mut connection = servers[0].connect("");
    let mut left = fill(&mut connection, "{slot}", COUNT);
    let first = clock() + FIRST;
    remove(&mut connection, &mut left, COUNT / 3);
    wait_until(first + SOON);
    expect_left(&mut connection, 0, &left);
    remove(&mut connection, &mut left, COUNT / 8);
    expect_left(&mut connection, 0, &left);
    end_all(&mut connection, 0, &left);
}

#[test]
fn renamed_after_a_later_time() {
    let server = start_server();
    let mut connection = server.connect("");
    let mut left = fill(&mut connection, "old", KEYS);
    let taken = fill(&mut connection, "new", KEYS / 2);
    let first = clock() + FIRST;
    let names: Vec<_> = mixed(&left).into_iter().zip(mixed(&taken)).collect();
    left.extend(taken);
    let mut steps = Vec::new();
    for (old, new) in names {
        steps.push((request(&[b"RENAME", &old, &new]), OK.to_vec()));
        let time = left.remove(&old).unwrap();
        left.insert(new, time);
    }
    send_all(&mut connection, steps);
    wait_until(first + SOON);
    expect_left(&mut connection, 0, &left);
    end_all(&mut connection, 0, &left);
}

#[test]
fn swapped_after_a_later_time() {
    let server = start_server();
    let mut connection = server.connect("");
    let mut one = fill(&mut connection, "one", KEYS);
    run(&mut connection, "SELECT 1", OK);
    let mut other = fill(&mut connection, "other", COUNT);
    let first = clock() + FIRST;
    remove(&mut connection, &mut other, COUNT / 4);
    run(&mut connection, "SWAPDB 0 1", OK);
    remove(&mut connection, &mut one, COUNT / 2);
    wait_until(first + SOON);
    expect_left(&mut connection, 1, &one);
    end_all(&mut connection, 1, &one);
    run(&mut connection, "SELECT 0", OK);
    expect_left(&mut connection, 0, &other);
    end_all(&mut connection, 0, &other);
}

#[test]
fn evicted_after_a_later_time() {
    const ADDED: usize = 12_000;
    let server = start_server_with(&[], &[("MAX_MEMORY", "8mb")]);
    let mut connection = server.connect("");
    let text = [b'v'; 1000];
    let time = clock() + LATER;
    let digits = time.to_string();
    let fill = |place: usize| {
        let key = key("key", place);
        let first: [&[u8]; 5] = [b"SET", &key, &text[..], b"PX", b"800"];
        let later: [&[u8]; 5] = [b"SET", &key, &text[..], b"PXAT", digits.as_bytes()];
        [first, later].map(|words| (request(&words), OK.to_vec()))
    };
    send_all(&mut connection, (0..ADDED).flat_map(fill));
    let first = clock() + FIRST;
    run(&mut connection, "CONFIG SET maxmemory 0", OK);
    wait_until(first + SOON);
    let mut left = Times::new();
    for place in 0..ADDED {
        let key = key("key", place);
        connection.send(&request(&[b"EXISTS", &key]));
        if connection.receive_exactly(ONE.len()) == ONE {
            left.insert(key, time);
        }
    }
    assert!((1..ADDED).contains(&left.len()), "{} are left", left.len());
    expect_left(&mut connection, 0, &left);
    end_all(&mut connection, 0, &left);
}

#[test]
fn later_and_then_earlier_again() {
    let server = start_server();
    let mut connection = server.connect("");
    let mut left = fill(&mut connection, "key", KEYS);
    let first = clock() + FIRST;
    let mut steps = Vec::new();
    for (place, key) in mixed(&left).into_iter().enumerate() {
        let time = match place % 5 {
            0 => first - FIRST + SOON,
            1 => first,
            2 => first + SOON,
            3 => first + LATER / 2 + place as i64,
            _ => continue,
        };
        steps.push(expire("PEXPIREAT", &key, time, ONE));
        left.remove(&key);
        if time > first + SOON {
            left.insert(key, time);
        }
    }
    send_all(&mut connection, steps);
    wait_until(first + 2 * SOON);
    expect_left(&mut connection, 0, &left);
    end_all(&mut connection, 0, &left);
}

#[test]
fn times_at_and_past_the_limits() {
    let server = start_server();
    let mut connection = server.connect("");
    let mut left = Times::new();
    let mut change = |connection: &mut Connection, start: i64, distance: i64| {
        let key = key("key", left.len());
        let time = start + distance;
        send_all(
            connection,
            [
                set(&key, "PXAT", start),
                expire("PEXPIREAT", &key, time, ONE),
                (request(&[b"PEXPIRETIME", &key]), number(time)),
            ],
        );
        left.insert(key, time);
    };
    let distances = [0, 1, FARTHEST - 1, FARTHEST, FARTHEST + 1, 2 * FARTHEST + 2];
    for distance in distances {
        change(&mut connection, clock() + FIRST, distance.max(LATER));
        change(&mut connection, clock() + LATER, distance);
        for start in [-FARTHEST - 1, -FARTHEST, -1, 0, 1, FARTHEST] {
            change(&mut connection, LAST_TIME + start, distance);
        }
        change(&mut connection, 1 << 50, distance);
    }
    let first = clock() + FIRST;
    let after: Vec<_> = (0..KEYS).map(|place| key("after", place)).collect();
    let after = after.iter().map(|key| set(key, "PXAT", first + SOON));
    send_all(&mut connection, after);
    expect_times(&mut connection, &left);
    wait_until(first + 2 * SOON);
    expect_left(&mut connection, 0, &left);
    let nearer = |key: Vec<u8>| (key.clone(), left[&key] - 1);
    let left: Times = mixed(&left).into_iter().map(nearer).collect();
    let steps = left
        .iter()
        .map(|(key, time)| expire("PEXPIREAT", key, *time, ONE));
    send_all(&mut connection, steps);
    expect_left(&mut connection, 0, &left);
    end_all(&mut connection, 0, &left);
}

#[test]
fn negative_times_for_keys_with_an_expiry() {
    let server = start_server();
    let mut connection = server.connect("");
    let start = clock();
    let commands = [
        ("EXPIRE", -1),
        ("EXPIRE", -start / 1000 - 1000),
        ("EXPIRE", -1_000_000_000_000),
        ("PEXPIRE", -1),
        ("PEXPIRE", -start - 1_000_000),
        ("PEXPIREAT", -1),
        ("PEXPIREAT", -FARTHEST),
        ("EXPIREAT", -1_000_000_000_000),
    ];
    let mut left = Times::new();
    for place in 0..COUNT {
        let key = key("key", place);
        let time = start + LATER + place as i64;
        let steps = [
            set(&key, "PXAT", time),
            make_later(&key, place, time + LATER / 3),
        ];
        send_all(&mut connection, steps.into_iter().take(1 + place % 2));
        left.insert(key, time + LATER / 3 * (place as i64 % 2));
    }
    let keys = mixed(&left);
    for (place, key) in keys.iter().take(COUNT / 2).enumerate() {
        let (name, time) = commands[place % commands.len()];
        let digits = time.to_string();
        let greater = [name.as_bytes(), key, digits.as_bytes(), b"GT"];
        let steps = [
            (request(&greater), ZERO.to_vec()),
            (request(&[b"PEXPIRETIME", key]), number(left[key])),
            expire(name, key, time, ONE),
            (request(&[b"PEXPIRETIME", key]), number(GONE)),
            expire(name, key, time, ZERO),
        ];
        send_all(&mut connection, steps);
        left.remove(key);
    }
    expect_left(&mut connection, 0, &left);
    end_all(&mut connection, 0, &left);
}

#[test]
fn later_again_and_again_past_the_first_end() {
    let server = start_server();
    let mut connection = server.connect("");
    let mut left = fill(&mut connection, "key", KEYS);
    let first = clock() + FIRST;
    wait_until(first - 2 * SOON);
    let mut is_past = false;
    while !is_past {
        is_past = clock() > first + 2 * SOON;
        let mut steps = Vec::new();
        for (place, key) in mixed(&left).into_iter().enumerate() {
            let time = left.get_mut(&key).unwrap();
            *time += 1 + place as i64 % 1000;
            steps.push(make_later(&key, place, *time));
        }
        send_all(&mut connection, steps);
        expect_times(&mut connection, &left);
        sleep(PAUSE);
    }
    expect_left(&mut connection, 0, &left);
    end_all(&mut connection, 0, &left);
}
