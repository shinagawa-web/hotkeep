use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, on_connection, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const ONE: &[u8] = b":1\r\n";
const LAST: &[u8] = b"$4\r\nlast\r\n$1\r\n1\r\n";

fn send(stream: &mut BufReader<TcpStream>, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    stream.get_mut().write_all(&request(&words)).unwrap();
}

fn read_until(stream: &mut BufReader<TcpStream>, end: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    while !bytes.ends_with(end) {
        let count = stream.read_until(end[end.len() - 1], &mut bytes).unwrap();
        assert!(count > 0, "closed: {}", bytes.escape_ascii());
    }
    bytes
}

fn follow(server: &OwnServer, connection: &mut Connection) -> BufReader<TcpStream> {
    let stream = TcpStream::connect(("127.0.0.1", server.port())).unwrap();
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    let mut stream = BufReader::new(stream);
    for line in ["listening-port 7777", "capa eof capa psync2"] {
        send(&mut stream, &format!("REPLCONF {line}"));
        read_until(&mut stream, b"+OK\r\n");
    }
    send(&mut stream, "PSYNC ? -1");
    let start = read_until(&mut stream, b"$EOF:");
    let start = String::from_utf8(start).unwrap();
    let offset = start.split_whitespace().nth(2).unwrap();
    let mut mark = [0; 42];
    stream.read_exact(&mut mark).unwrap();
    read_until(&mut stream, &mark[..40]);
    let deadline = Instant::now() + PATIENCE;
    while !ask(connection, "INFO replication").contains("state=online") {
        assert!(Instant::now() < deadline, "the copy does not end");
        send(&mut stream, &format!("REPLCONF ACK {offset}"));
        sleep(Duration::from_millis(5));
    }
    send(&mut stream, &format!("REPLCONF ACK {offset}"));
    stream
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&[request(&words), request(&[b"PING"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(b"+PONG\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    String::from_utf8_lossy(&reply).into()
}

fn is_valkey(connection: &mut Connection) -> bool {
    ask(connection, "INFO server").contains("server_name:valkey")
}

fn has(bytes: &[u8], part: &[u8]) -> bool {
    bytes.windows(part.len()).any(|found| found == part)
}

fn add(connection: &mut Connection, key: &str, count: usize) {
    let elements: Vec<_> = (0..count).map(|number| number.to_string()).collect();
    run(
        connection,
        &format!("PFADD {key} {}", elements.join(" ")),
        ONE,
    );
}

// Values that start with `HLL:` are what hotkeep made up to version 0.2.0. Valkey does not know
// them, so there is nothing to test on it.
fn expect_form_of_valkey(count: usize, start: &[u8]) {
    let (server, other) = (start_server(), start_server());
    let (mut connection, mut second) = (server.connect(""), other.connect(""));
    if is_valkey(&mut connection) {
        return;
    }
    let mut replica = follow(&server, &mut connection);
    run(&mut connection, "SET key HLL:", OK);
    add(&mut connection, "key", count);
    run(&mut connection, "SET last 1", OK);
    let bytes = read_until(&mut replica, LAST);
    assert!(has(&bytes, start), "{}", bytes.escape_ascii());
    assert!(!has(&bytes, b"HLL:") && !has(&bytes, b"HLL#"));
    second.send(&bytes);
    second.send(&request(&[b"ECHO", b"end"]));
    let mut replies = Vec::new();
    while !replies.ends_with(b"$3\r\nend\r\n") {
        replies.extend(second.receive_exactly(1));
    }
    let counted = [&mut connection, &mut second].map(|link| ask(link, "PFCOUNT key"));
    assert_eq!(counted[0], counted[1]);
    assert!(counted[0].starts_with(':'), "{}", counted[0]);
}

#[test]
fn a_small_value_of_an_older_version_reaches_valkey_in_its_form() {
    expect_form_of_valkey(3, b"HYLL\x01");
}

#[test]
fn a_large_value_of_an_older_version_reaches_valkey_in_its_form() {
    expect_form_of_valkey(5000, b"HYLL\0");
}

#[test]
fn a_dump_of_an_older_value_keeps_its_form() {
    on_connection(|connection| {
        if is_valkey(connection) {
            return;
        }
        run(connection, "SET older-dumped HLL:", OK);
        run(connection, "PFADD older-dumped a b c", ONE);
        connection.send(&request(&[b"DUMP", b"older-dumped"]));
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n") {
            head.extend(connection.receive_exactly(1));
        }
        let length = String::from_utf8(head).unwrap();
        let length: usize = length[1..].trim_end().parse().unwrap();
        let mut dump = connection.receive_exactly(length + 2);
        dump.truncate(length);
        connection.send(&request(&[b"RESTORE", b"older-restored", b"0", &dump]));
        connection.expect_reply(OK);
        run(connection, "PFADD older-restored a b", b":0\r\n");
        run(connection, "PFADD older-restored d", ONE);
        run(connection, "PFCOUNT older-restored older-dumped", b":4\r\n");
        run(connection, "GETRANGE older-restored 0 2", b"$3\r\nHLL\r\n");
    });
}
