use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);

struct Replica {
    stream: BufReader<TcpStream>,
    id: String,
    offset: usize,
}

impl Replica {
    fn connect(server: &OwnServer, options: &str) -> Replica {
        let stream = TcpStream::connect(("127.0.0.1", server.port())).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        let mut replica = Replica {
            stream: BufReader::new(stream),
            id: String::new(),
            offset: 0,
        };
        replica.ask("PING", "+PONG");
        replica.ask("REPLCONF listening-port 7777", "+OK");
        replica.ask(&format!("REPLCONF {options}"), "+OK");
        replica.ask("REPLCONF version 9.2.2", "+OK");
        replica
    }

    fn send(&mut self, line: &str) {
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        self.stream.get_mut().write_all(&request(&words)).unwrap();
    }

    fn ask(&mut self, line: &str, reply: &str) {
        self.send(line);
        assert_eq!(self.read_line(), reply, "{line}");
    }

    fn read_line(&mut self) -> String {
        let mut line = String::new();
        while line.trim_end().is_empty() {
            line.clear();
            assert!(self.stream.read_line(&mut line).unwrap() > 0, "closed");
        }
        line.trim_end().into()
    }

    fn start_copy(&mut self) {
        self.send("PSYNC ? -1");
        let line = self.read_line();
        let words: Vec<_> = line.split(' ').collect();
        assert_eq!((words[0], words.len()), ("+FULLRESYNC", 3), "{line}");
        assert_eq!(words[1].len(), 40);
        self.id = words[1].into();
        self.offset = words[2].parse().unwrap();
    }

    fn read_file(&mut self) -> Vec<u8> {
        let head = self.read_line();
        let mut file = Vec::new();
        if let Some(mark) = head.strip_prefix("$EOF:") {
            assert_eq!(mark.len(), 40);
            while !file.ends_with(mark.as_bytes()) {
                let end = mark.as_bytes()[39];
                assert!(
                    self.stream.read_until(end, &mut file).unwrap() > 0,
                    "closed"
                );
            }
            file.truncate(file.len() - 40);
        } else {
            file.resize(head[1..].parse().unwrap(), 0);
            self.stream.read_exact(&mut file).unwrap();
        }
        file
    }

    fn confirm(&mut self) {
        self.send(&format!("REPLCONF ACK {}", self.offset));
    }

    fn copy(server: &OwnServer) -> (Replica, Vec<u8>) {
        let mut replica = Replica::connect(server, "capa eof capa psync2");
        replica.start_copy();
        let file = replica.read_file();
        replica.confirm();
        (replica, file)
    }

    fn read_length(&mut self) -> usize {
        let mut line = String::new();
        assert!(self.stream.read_line(&mut line).unwrap() > 0, "closed");
        self.offset += line.len();
        line[1..].trim_end().parse().unwrap()
    }

    fn read_change(&mut self) -> String {
        let deadline = Instant::now() + PATIENCE;
        loop {
            assert!(Instant::now() < deadline, "no change comes");
            let count = self.read_length();
            let mut words = Vec::new();
            for _ in 0..count {
                let mut word = vec![0; self.read_length() + 2];
                self.stream.read_exact(&mut word).unwrap();
                self.offset += word.len();
                words.push(word[..word.len() - 2].escape_ascii().to_string());
            }
            if words[0] != "PING" && words[0] != "REPLCONF" {
                return words.join(" ");
            }
        }
    }

    fn wait_until_online(&self, connection: &mut Connection) {
        wait_until(|| ask_text(connection, "INFO replication").contains("state=online"));
    }
}

fn ask_text(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n") {
        head.extend(connection.receive_exactly(1));
    }
    let length: usize = String::from_utf8_lossy(&head)[1..]
        .trim_end()
        .parse()
        .unwrap();
    String::from_utf8(connection.receive_exactly(length + 2)).unwrap()
}

fn wait_until(mut is_done: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !is_done() {
        assert!(Instant::now() < deadline, "it does not happen");
        sleep(PAUSE);
    }
}

fn run_all(connection: &mut Connection, lines: &[&str]) {
    for line in lines {
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        connection.send(&[request(&words), request(&[b"PING"])].concat());
        let mut reply = Vec::new();
        while !reply.ends_with(b"+PONG\r\n") {
            reply.extend(connection.receive_exactly(1));
        }
        assert!(!reply.starts_with(b"-"), "{line}: {}", reply.escape_ascii());
    }
}

fn start() -> (OwnServer, Connection, Replica) {
    let server = start_server();
    let mut connection = server.connect("");
    let (replica, _) = Replica::copy(&server);
    replica.wait_until_online(&mut connection);
    (server, connection, replica)
}

#[test]
fn a_hyperloglog_has_the_bytes_of_valkey() {
    let (server, mut connection, mut replica) = start();
    run_all(&mut connection, &["PFADD p a"]);
    assert_eq!(replica.read_change(), "SELECT 0");
    let change = replica.read_change();
    let is_known = change.starts_with("PFADD p a") || change.starts_with("SET p HYLL");
    assert!(is_known, "{change}");
    let (_, file) = Replica::copy(&server);
    let own = [b"HLL:", b"HLL#"];
    assert!(
        !file
            .windows(4)
            .any(|part| own.iter().any(|name| part == *name))
    );
}

#[test]
fn info_has_the_id_and_the_offset_of_the_stream() {
    let (_server, mut connection, mut replica) = start();
    run_all(&mut connection, &["SET a 1"]);
    while replica.read_change() != "SET a 1" {}
    let text = ask_text(&mut connection, "INFO replication");
    let id = format!("master_replid:{}\r\n", replica.id);
    assert!(text.contains(&id), "{id}{text}");
    let offset = format!("master_repl_offset:{}\r\n", replica.offset);
    assert!(text.contains(&offset), "{offset}{text}");
}

#[test]
fn wait_counts_the_replica() {
    let (_server, mut connection, mut replica) = start();
    run_all(&mut connection, &["SET a 1"]);
    while replica.read_change() != "SET a 1" {}
    replica.confirm();
    let offset = format!("offset={},", replica.offset);
    wait_until(|| ask_text(&mut connection, "INFO replication").contains(&offset));
    run(&mut connection, "WAIT 1 100", b":1\r\n");
}

#[test]
fn move_is_sent_without_other_words() {
    let (_server, mut connection, mut replica) = start();
    run_all(&mut connection, &["SET a 1", "MOVE a 1"]);
    while replica.read_change() != "SET a 1" {}
    assert_eq!(replica.read_change(), "MOVE a 1");
}
