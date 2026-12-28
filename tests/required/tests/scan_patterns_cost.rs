use std::time::Duration;
use support::{Connection, cpu_time, exchange, on_connection, request, set};

const LETTERS: usize = 4000;
const STARS: usize = 20;
const MOST: Duration = Duration::from_secs(1);
const MOST_STEPS: usize = 1000;

fn read_line(connection: &mut Connection) -> Vec<u8> {
    let mut line = connection.receive_exactly(4);
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    line
}

fn read_length(connection: &mut Connection, kind: u8) -> usize {
    let line = read_line(connection);
    assert!(line[0] == kind, "received \"{}\"", line.escape_ascii());
    let digits = str::from_utf8(&line[1..line.len() - 2]).unwrap();
    digits.parse().unwrap()
}

fn read_bulk(connection: &mut Connection) -> Vec<u8> {
    let length = read_length(connection, b'$');
    let mut bulk = connection.receive_exactly(length + 2);
    bulk.truncate(length);
    bulk
}

fn step(connection: &mut Connection, arguments: &[&[u8]]) -> (Vec<u8>, Vec<Vec<u8>>) {
    connection.send(&request(arguments));
    assert_eq!(read_length(connection, b'*'), 2);
    let cursor = read_bulk(connection);
    let count = read_length(connection, b'*');
    let found = (0..count).map(|_| read_bulk(connection)).collect();
    (cursor, found)
}

fn check_cost(connection: &mut Connection, command: &[&[u8]], expected: &[&[u8]]) {
    for (part, end, matches) in [
        ("a*", "b", false),
        ("*a", "*b", false),
        ("*?", "b", false),
        ("a*", "a", true),
    ] {
        let pattern = part.repeat(STARS) + end;
        let start = cpu_time();
        let mut cursor = b"0".to_vec();
        let mut all = Vec::new();
        for _ in 0..MOST_STEPS {
            let options: [&[u8]; 3] = [&cursor, b"MATCH", pattern.as_bytes()];
            let (next, found) = step(connection, &[command, &options].concat());
            all.extend(found);
            cursor = next;
            if cursor == b"0" {
                break;
            }
        }
        let time = cpu_time() - start;
        println!("the server worked for {time:?}");
        assert!(cursor == b"0", "the walk does not end");
        assert!(all.is_empty() != matches, "{pattern}");
        assert!(all.chunks(expected.len()).all(|found| found == expected));
        assert!(time < MOST, "{pattern} took {time:?}");
    }
}

#[test]
fn many_stars() {
    on_connection(|connection| {
        let long = b"a".repeat(LETTERS);
        set(connection, &long, b"value");
        check_cost(connection, &[b"SCAN"], &[&long]);
        let hset = request(&[b"HSET", b"hash", &long, b"value"]);
        exchange(connection, &hset, b":1\r\n");
        check_cost(connection, &[b"HSCAN", b"hash"], &[&long, b"value"]);
    });
}
