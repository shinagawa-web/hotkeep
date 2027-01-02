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

fn find_change(bytes: &[u8]) -> &[u8] {
    let name = bytes
        .windows(6)
        .position(|word| word.eq_ignore_ascii_case(b"MSETEX"));
    let name = name.expect("no MSETEX in the changes");
    let start = bytes[..name]
        .iter()
        .rposition(|byte| *byte == b'*')
        .unwrap();
    let length = bytes[name..].iter().position(|byte| *byte == b'*').unwrap();
    &bytes[start..name + length]
}

#[test]
fn a_replica_can_run_an_msetex_that_names_its_time_twice() {
    let (server, other) = (start_server(), start_server());
    let (mut connection, mut second) = (server.connect(""), other.connect(""));
    let mut replica = follow(&server, &mut connection);
    for options in ["EX 100 EX 200", "PX 100000 NX PX 300000"] {
        run(
            &mut connection,
            "DEL key",
            if options.contains("NX") {
                b":1\r\n"
            } else {
                b":0\r\n"
            },
        );
        run(
            &mut connection,
            &format!("MSETEX 1 key 1 {options}"),
            b":1\r\n",
        );
        run(&mut connection, "SET last 1", OK);
        let bytes = read_until(&mut replica, LAST);
        run(&mut second, "FLUSHALL", OK);
        second.send(find_change(&bytes));
        second.expect_reply(b":1\r\n");
        let ends = [&mut connection, &mut second].map(|link| ask(link, "PEXPIRETIME key"));
        assert_eq!(ends[0], ends[1]);
    }
}
