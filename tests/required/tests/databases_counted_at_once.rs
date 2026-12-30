use std::sync::Barrier;
use std::thread::scope;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, exchange, key, request, start_server};

const KEYS: usize = 400;
const COUNTING: usize = 6;
const WORK: Duration = Duration::from_millis(1000);

fn command(name: &str, words: &[Vec<u8>]) -> Vec<u8> {
    let words = words.iter().map(Vec::as_slice);
    request(
        &[name.as_bytes()]
            .into_iter()
            .chain(words)
            .collect::<Vec<_>>(),
    )
}

fn receive_size(connection: &mut Connection) -> usize {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    str::from_utf8(&line[1..line.len() - 2])
        .unwrap()
        .parse()
        .unwrap()
}

fn receive_count(connection: &mut Connection, name: &str) -> usize {
    let count = receive_size(connection);
    if name == "KEYS" {
        for _ in 0..count {
            let length = receive_size(connection);
            connection.receive_exactly(length + 2);
        }
    }
    count
}

fn count_all(server: &OwnServer, name: &str, words: &[Vec<u8>], end: Instant) -> Vec<usize> {
    let mut connection = server.connect("a client that counts: ");
    let count = command(name, words);
    let mut found = Vec::new();
    while Instant::now() < end {
        connection.send(&count);
        found.push(receive_count(&mut connection, name));
    }
    found
}

fn change_all(server: &OwnServer, end: Instant) {
    let mut connection = server.connect("the client that writes: ");
    let keys: Vec<_> = (0..KEYS).map(|number| key("together", number)).collect();
    let pairs = keys.iter().flat_map(|key| [key.clone(), key.clone()]);
    let set = command("MSET", &pairs.collect::<Vec<_>>());
    let delete = command("DEL", &keys);
    let deleted = format!(":{KEYS}\r\n");
    while Instant::now() < end {
        exchange(&mut connection, &set, OK);
        exchange(&mut connection, &delete, deleted.as_bytes());
    }
}

fn expect_all_or_none(name: &str, words: &[Vec<u8>]) {
    let server = start_server();
    let ready = Barrier::new(COUNTING + 1);
    let found: Vec<_> = scope(|scope| {
        let counting = [(); COUNTING].map(|()| {
            scope.spawn(|| {
                ready.wait();
                count_all(&server, name, words, Instant::now() + WORK)
            })
        });
        ready.wait();
        change_all(&server, Instant::now() + WORK);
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
fn dbsize_of_keys_changed_together() {
    expect_all_or_none("DBSIZE", &[]);
}

#[test]
fn keys_of_a_database_changed_together() {
    expect_all_or_none("KEYS", &[b"*".to_vec()]);
}
