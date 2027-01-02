use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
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
    String::from_utf8(reply).unwrap()
}

fn compare_after(lines: &[&str]) {
    let (server, other) = (start_server(), start_server());
    let (mut connection, mut second) = (server.connect(""), other.connect(""));
    let mut replica = follow(&server, &mut connection);
    for line in lines {
        for start in ["DEL key", "SET text HLL:abcd", "PFADD key a b"] {
            ask(&mut connection, start);
        }
        ask(&mut connection, line);
        run(&mut connection, "SET last 1", OK);
        let bytes = read_until(&mut replica, LAST);
        second.send(&bytes);
        second.send(&request(&[b"ECHO", b"end"]));
        let mut replies = Vec::new();
        while !replies.ends_with(b"$3\r\nend\r\n") {
            replies.extend(second.receive_exactly(1));
        }
        let texts = [&mut connection, &mut second].map(|link| read_text(link, "key"));
        assert_eq!(texts[0], texts[1], "{line}");
    }
}

fn read_text(connection: &mut Connection, key: &str) -> String {
    connection.send(&request(&[b"GET", key.as_bytes()]));
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n") {
        head.extend(connection.receive_exactly(1));
    }
    let length = String::from_utf8(head).unwrap();
    let length: usize = length[1..].trim_end().parse().unwrap();
    let text = connection.receive_exactly(length + 2);
    text.escape_ascii().to_string()
}

#[test]
fn a_replica_gets_a_hyperloglog_that_a_write_has_broken() {
    compare_after(&[
        "SETBIT key 7 1",
        "SETRANGE key 0 x",
        "BITFIELD key SET u8 0 1",
    ]);
}
