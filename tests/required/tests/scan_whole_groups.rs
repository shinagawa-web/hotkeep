use support::{Connection, exchange, key, on_connection, request};

const MEMBERS: usize = 1000;

fn read_length(connection: &mut Connection, kind: u8) -> usize {
    let mut line = connection.receive_exactly(4);
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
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

fn check_one_step(add: &[u8], scan: &[u8], group: &[u8], words: fn(usize) -> Vec<Vec<u8>>) {
    let size = words(0).len();
    on_connection(|connection| {
        let members: Vec<_> = (0..MEMBERS).flat_map(words).collect();
        let mut arguments = vec![add, group];
        arguments.extend(members.iter().map(Vec::as_slice));
        let reply = format!(":{MEMBERS}\r\n");
        exchange(connection, &request(&arguments), reply.as_bytes());
        connection.send(&request(&[scan, group, b"0", b"COUNT", b"1000"]));
        assert_eq!(read_length(connection, b'*'), 2);
        assert_eq!(read_bulk(connection), b"0");
        let count = read_length(connection, b'*');
        for _ in 0..count {
            read_bulk(connection);
        }
        assert_eq!(count, MEMBERS * size);
    });
}

#[test]
fn one_step_shows_a_whole_hash() {
    check_one_step(b"HSET", b"HSCAN", b"whole-hash", |number| {
        vec![key("field", number), b"value".to_vec()]
    });
}

#[test]
fn one_step_shows_a_whole_set() {
    check_one_step(b"SADD", b"SSCAN", b"whole-set", |number| {
        vec![key("member", number)]
    });
}

#[test]
fn one_step_shows_a_whole_sorted_set() {
    check_one_step(b"ZADD", b"ZSCAN", b"whole-sorted-set", |number| {
        vec![number.to_string().into_bytes(), key("member", number)]
    });
}
