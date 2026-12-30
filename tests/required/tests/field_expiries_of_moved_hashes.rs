use std::ops::Range;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, bulk, exchange, key, request, run, start_cluster, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const ONE: &[u8] = b":1\r\n";
const BATCH: usize = 200;
const KEYS: usize = 6000;
const IN_ONE_SLOT: usize = 1500;
const KINDS: usize = 4;
const LONG: usize = 1;
const SHORT: usize = 2;
const PARTLY: usize = 3;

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
    let mut steps = Vec::new();
    for number in numbers {
        let (key, value) = (key(name, number), value(name, number));
        let short = (600 + number % 200).to_string();
        let time = if number % KINDS == LONG {
            "5000000"
        } else {
            &short
        };
        if number % KINDS != SHORT {
            let words = [&b"HSET"[..], &key, b"kept", &value];
            steps.push((request(&words), ONE.to_vec()));
        }
        if number % KINDS != 0 {
            let start = [&b"HSETEX"[..], &key, b"PX", time.as_bytes()];
            let words = [&start[..], &[b"FIELDS", b"1", b"ending", &value]].concat();
            steps.push((request(&words), ONE.to_vec()));
        }
    }
    send_all(connection, steps);
}

fn mixed(count: usize) -> impl Iterator<Item = usize> {
    (0..count).map(move |number| number * 7919 % count)
}

fn lasting(count: usize) -> impl Iterator<Item = usize> {
    mixed(count).filter(|number| number % KINDS != SHORT)
}

fn remove(connection: &mut Connection, name: &str, numbers: impl Iterator<Item = usize>) {
    let remove = |number| (request(&[b"DEL", &key(name, number)]), ONE.to_vec());
    send_all(connection, numbers.map(remove).collect());
}

fn wait_for_size(connection: &mut Connection, size: usize) {
    let deadline = Instant::now() + LIMIT;
    let wanted = format!(":{size}\r\n");
    loop {
        connection.send(&request(&[b"DBSIZE"]));
        let mut reply = Vec::new();
        while !reply.ends_with(b"\r\n") {
            reply.extend(connection.receive_exactly(1));
        }
        if reply == wanted.as_bytes() {
            break;
        }
        let reply = String::from_utf8_lossy(&reply);
        assert!(
            Instant::now() < deadline,
            "DBSIZE gives {reply:?}, not {size}"
        );
        sleep(PAUSE);
    }
}

fn wait_for_length(connection: &mut Connection, key: &[u8], fields: usize) {
    let deadline = Instant::now() + LIMIT;
    let wanted = format!(":{fields}\r\n");
    loop {
        connection.send(&request(&[b"HLEN", key]));
        let reply = connection.receive_exactly(wanted.len());
        if reply == wanted.as_bytes() {
            break;
        }
        let (key, reply) = (key.escape_ascii(), reply.escape_ascii());
        assert!(
            Instant::now() < deadline,
            "HLEN {key} gives {reply}, not {fields}"
        );
        sleep(PAUSE);
    }
}

fn expect_left(connection: &mut Connection, left: &[(Vec<u8>, Vec<u8>, usize)]) {
    wait_for_size(connection, left.len());
    let mut steps = Vec::new();
    for (key, value, kind) in left {
        let is_long = *kind == LONG;
        wait_for_length(connection, key, 1 + usize::from(is_long));
        let ending = if is_long {
            bulk(value)
        } else {
            b"$-1\r\n".to_vec()
        };
        let kept = request(&[b"HGET", key, b"kept"]);
        steps.push((kept, bulk(value)));
        steps.push((request(&[b"HGET", key, b"ending"]), ending));
    }
    send_all(connection, steps);
}

fn left(name: &str, numbers: impl Iterator<Item = usize>) -> Vec<(Vec<u8>, Vec<u8>, usize)> {
    numbers
        .map(|number| (key(name, number), value(name, number), number % KINDS))
        .collect()
}

#[test]
fn hashes_of_one_slot_removed_in_mixed_order() {
    let servers = start_cluster(1);
    let mut connection = servers[0].connect("");
    let name = "{slot}";
    fill(&mut connection, name, 0..IN_ONE_SLOT);
    let removed = lasting(IN_ONE_SLOT).take(IN_ONE_SLOT / 2);
    remove(&mut connection, name, removed);
    let kept = lasting(IN_ONE_SLOT).skip(IN_ONE_SLOT / 2);
    expect_left(&mut connection, &left(name, kept));
}

#[test]
fn hashes_removed_before_and_after_a_swap() {
    let server = start_server();
    let mut connection = server.connect("");
    fill(&mut connection, "first", 0..KEYS);
    run(&mut connection, "SELECT 1", OK);
    fill(&mut connection, "second", 0..KEYS / 2);
    remove(&mut connection, "second", lasting(KEYS / 2).take(KEYS / 8));
    run(&mut connection, "SWAPDB 0 1", OK);
    remove(&mut connection, "first", lasting(KEYS).take(KEYS / 2));
    expect_left(
        &mut connection,
        &left("first", lasting(KEYS).skip(KEYS / 2)),
    );
    run(&mut connection, "SELECT 0", OK);
    let kept = lasting(KEYS / 2).skip(KEYS / 8);
    expect_left(&mut connection, &left("second", kept));
}

#[test]
fn new_hashes_after_flushall() {
    let server = start_server();
    let mut connection = server.connect("");
    fill(&mut connection, "old", 0..KEYS);
    remove(&mut connection, "old", lasting(KEYS).take(KEYS / 4));
    run(&mut connection, "FLUSHALL", OK);
    fill(&mut connection, "new", 0..KEYS);
    remove(&mut connection, "new", lasting(KEYS).take(KEYS / 4));
    expect_left(&mut connection, &left("new", lasting(KEYS).skip(KEYS / 4)));
}

#[test]
fn renamed_hashes() {
    let servers = start_cluster(1);
    let mut connection = servers[0].connect("");
    let (old, new) = ("{slot}old", "{slot}new");
    fill(&mut connection, old, 0..IN_ONE_SLOT);
    fill(&mut connection, new, 0..IN_ONE_SLOT / 2);
    let rename = |number| {
        let words = [&b"RENAME"[..], &key(old, number), &key(new, number)];
        (request(&words), OK.to_vec())
    };
    let renamed = lasting(IN_ONE_SLOT).map(rename);
    send_all(&mut connection, renamed.collect());
    let shorten = |number| {
        let start = [&b"HPEXPIRE"[..], &key(new, number), b"300"].map(<[u8]>::to_vec);
        let end = [&b"FIELDS"[..], b"1", b"ending"].map(<[u8]>::to_vec);
        let words = [start, end].concat();
        let words = words.iter().map(Vec::as_slice).collect::<Vec<_>>();
        (request(&words), b"*1\r\n:1\r\n".to_vec())
    };
    let long = || lasting(IN_ONE_SLOT).filter(|number| number % KINDS == LONG);
    let shortened = long().step_by(2).map(shorten);
    send_all(&mut connection, shortened.collect());
    let shortened = long().step_by(2).collect::<Vec<_>>();
    let place = |number: usize| {
        let is_long = number % KINDS == LONG && !shortened.contains(&number);
        let kind = if is_long { LONG } else { PARTLY };
        (key(new, number), value(old, number), kind)
    };
    let left = lasting(IN_ONE_SLOT).map(place).collect::<Vec<_>>();
    expect_left(&mut connection, &left);
}
