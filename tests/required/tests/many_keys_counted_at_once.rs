use std::sync::{Barrier, Once};
use std::thread::scope;
use std::time::{Duration, Instant, UNIX_EPOCH};
use support::{Connection, OK, connect, exchange, key, request};

const KEYS: usize = 400;
const FILLING: usize = 100_000;
const BATCH: usize = 1000;
const ROUNDS: usize = 10;
const COUNTING: usize = 6;
const WORK: Duration = Duration::from_millis(1000);
const ENDS: usize = 40;
const LIFE: Duration = Duration::from_millis(30);

static FILLED: Once = Once::new();

fn command(name: &str, keys: &[Vec<u8>]) -> Vec<u8> {
    let mut words = vec![name.as_bytes()];
    words.extend(keys.iter().map(Vec::as_slice));
    request(&words)
}

fn receive_number(connection: &mut Connection) -> usize {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let digits = line.strip_prefix(b":").unwrap().trim_ascii_end();
    str::from_utf8(digits).unwrap().parse().unwrap()
}

fn set_all(keys: &[Vec<u8>]) -> Vec<u8> {
    let pairs = keys.iter().flat_map(|key| [key.clone(), key.clone()]);
    command("MSET", &pairs.collect::<Vec<_>>())
}

fn fill() {
    let mut connection = connect("the client that fills: ");
    for start in (0..FILLING).step_by(BATCH) {
        let keys: Vec<_> = (start..start + BATCH).map(|n| key("filling", n)).collect();
        exchange(&mut connection, &set_all(&keys), OK);
    }
}

fn change_all(connection: &mut Connection, keys: &[Vec<u8>], end: Instant) {
    let requests = [set_all(keys), command("DEL", keys)]
        .concat()
        .repeat(ROUNDS);
    let replies = format!("+OK\r\n:{KEYS}\r\n").repeat(ROUNDS);
    while Instant::now() < end {
        exchange(connection, &requests, replies.as_bytes());
    }
}

fn count_all(connection: &mut Connection, count: &[u8], end: Instant) -> Vec<usize> {
    let mut found = Vec::new();
    while Instant::now() < end {
        connection.send(count);
        found.push(receive_number(connection));
    }
    found
}

fn expect_all_or_none(name: &str) {
    FILLED.call_once(fill);
    let keys: Vec<_> = (0..KEYS).map(|number| key(name, number)).collect();
    let count = command(name, &keys);
    let ready = Barrier::new(COUNTING + 1);
    let found: Vec<_> = scope(|scope| {
        let counting = [(); COUNTING].map(|()| {
            scope.spawn(|| {
                let mut connection = connect("a client that counts: ");
                ready.wait();
                count_all(&mut connection, &count, Instant::now() + WORK)
            })
        });
        let mut connection = connect("the client that writes: ");
        ready.wait();
        change_all(&mut connection, &keys, Instant::now() + WORK);
        let found = counting
            .into_iter()
            .flat_map(|client| client.join().unwrap());
        found.collect()
    });
    let partial: Vec<_> = found.iter().filter(|count| **count % KEYS > 0).collect();
    assert!(
        partial.is_empty(),
        "{name}: {} of {} counts are of a command half done, as {:?}",
        partial.len(),
        found.len(),
        partial[0]
    );
}

#[test]
fn exists_of_keys_changed_together() {
    expect_all_or_none("EXISTS");
}

#[test]
fn touch_of_keys_changed_together() {
    expect_all_or_none("TOUCH");
}

fn set_all_before_their_end(connection: &mut Connection, keys: &[Vec<u8>]) {
    let mut life = LIFE;
    loop {
        let end = (UNIX_EPOCH.elapsed().unwrap() + life).as_millis();
        let options = [b"PXAT".to_vec(), end.to_string().into_bytes()];
        let sets = keys.iter().flat_map(|key| {
            let words = [key.clone(), key.clone()].into_iter();
            command("SET", &words.chain(options.clone()).collect::<Vec<_>>())
        });
        let sets = sets.collect::<Vec<_>>();
        exchange(connection, &sets, OK.repeat(KEYS).as_slice());
        if UNIX_EPOCH.elapsed().unwrap().as_millis() < end {
            return;
        }
        life *= 2;
    }
}

#[test]
fn exists_of_keys_that_end_together() {
    let keys: Vec<_> = (0..KEYS).map(|number| key("ending", number)).collect();
    let count = command("EXISTS", &keys);
    let mut connection = connect("the client: ");
    for _ in 0..ENDS {
        set_all_before_their_end(&mut connection, &keys);
        let mut found = KEYS;
        while found > 0 {
            assert_eq!(found, KEYS, "keys of one end are counted in part");
            connection.send(&count);
            found = receive_number(&mut connection);
        }
    }
}
