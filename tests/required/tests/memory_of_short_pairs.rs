use support::{Connection, on_connection, request, set_many};

const KEYS: usize = 100_000;
const SIZE: usize = 11;
const MOST: usize = 74;

fn used_memory(connection: &mut Connection) -> usize {
    connection.send(&request(&[b"INFO", b"memory"]));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length: usize = start.trim_end()[1..].parse().unwrap();
    let text = String::from_utf8(connection.receive_exactly(length + 2)).unwrap();
    let mut numbers = text
        .lines()
        .filter_map(|line| line.strip_prefix("used_memory:"));
    numbers.next().unwrap().parse().unwrap()
}

#[test]
fn a_short_pair_needs_little_memory() {
    on_connection(|connection| {
        let before = used_memory(connection);
        set_many(connection, "s", 0..KEYS, SIZE);
        let grown = used_memory(connection) - before;
        assert!(
            grown <= KEYS * MOST,
            "{KEYS} short pairs need {grown} bytes"
        );
    });
}
