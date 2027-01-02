use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, exchange, request, run, start_server_with};

const HASHES: usize = 64;
const FIELDS: usize = 4000;
const ROUND: Duration = Duration::from_millis(300);

fn fill(connection: &mut Connection) {
    let names: Vec<_> = (0..FIELDS).map(|field| format!("f{field}")).collect();
    let pairs: Vec<_> = names.iter().flat_map(|name| [name.as_str(), "5"]).collect();
    for hash in 0..HASHES {
        let key = format!("hash{hash}");
        let words = [&["HSET", &key, "last", "5"], &*pairs].concat();
        let words: Vec<_> = words.into_iter().map(str::as_bytes).collect();
        let reply = format!(":{}\r\n", FIELDS + 1);
        exchange(connection, &request(&words), reply.as_bytes());
        let line = format!("HPEXPIRE {key} 1 FIELDS {FIELDS} {}", names.join(" "));
        let reply = format!("*{FIELDS}\r\n{}", ":1\r\n".repeat(FIELDS));
        run(connection, &line, reply.as_bytes());
    }
}

fn read_length(connection: &mut Connection, hash: usize) -> usize {
    let key = format!("hash{hash}");
    connection.send(&request(&[b"HLEN", key.as_bytes()]));
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let reply = String::from_utf8(reply).unwrap();
    reply[1..].trim_end().parse().unwrap()
}

fn read_lengths(connection: &mut Connection) -> Vec<usize> {
    let hashes = 0..HASHES;
    hashes.map(|hash| read_length(connection, hash)).collect()
}

#[test]
fn no_field_is_removed_after_the_removal_is_turned_off() {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let mut connection = server.connect("");
    run(&mut connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    fill(&mut connection);
    run(&mut connection, "DEBUG SET-ACTIVE-EXPIRE 1", OK);
    while read_lengths(&mut connection) == [FIELDS + 1; HASHES] {}
    run(&mut connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    let left = read_lengths(&mut connection);
    assert!(left.iter().any(|length| *length > 1));
    sleep(ROUND);
    assert_eq!(read_lengths(&mut connection), left);
}
