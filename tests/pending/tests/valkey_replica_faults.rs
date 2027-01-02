use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const LARGE: usize = 1 << 20;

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

    fn read_request(&mut self) -> String {
        let count = self.read_length();
        let mut words = Vec::new();
        for _ in 0..count {
            let mut word = vec![0; self.read_length() + 2];
            self.stream.read_exact(&mut word).unwrap();
            self.offset += word.len();
            words.push(word[..word.len() - 2].escape_ascii().to_string());
        }
        words.join(" ")
    }

    fn read_change(&mut self) -> String {
        let deadline = Instant::now() + PATIENCE;
        loop {
            assert!(Instant::now() < deadline, "no change comes");
            let change = self.read_request();
            if !change.starts_with("PING") && !change.starts_with("REPLCONF") {
                return change;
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
fn role_has_the_offset_of_the_stream() {
    let (_server, mut connection, mut replica) = start();
    run_all(&mut connection, &["SET a 1"]);
    while replica.read_change() != "SET a 1" {}
    connection.send(&request(&[b"ROLE"]));
    let head = format!("*3\r\n$6\r\nmaster\r\n:{}\r\n*1\r\n", replica.offset);
    connection.expect_reply(head.as_bytes());
}

#[test]
fn a_replica_of_hotkeep_beside_it_keeps_the_own_id() {
    let (server, mut connection, replica) = start();
    if ask_text(&mut connection, "INFO server").contains("server_name:valkey") {
        return;
    }
    let follower = start_server();
    let mut reader = follower.connect("");
    let line = format!("REPLICAOF 127.0.0.1 {}", server.port());
    run(&mut reader, &line, b"+OK\r\n");
    wait_until(|| ask_text(&mut reader, "INFO replication").contains("master_link_status:up"));
    run_all(&mut connection, &["SET a 1"]);
    let id = |text: &str| text.split("master_replid:").nth(1).unwrap()[..40].to_string();
    let own = id(&ask_text(&mut connection, "INFO replication"));
    assert_ne!(own, replica.id);
    assert_eq!(id(&ask_text(&mut reader, "INFO replication")), own);
    run(&mut reader, "REPLICAOF NO ONE", b"+OK\r\n");
    wait_until(|| id(&ask_text(&mut connection, "INFO replication")) == replica.id);
}

#[test]
fn wait_asks_for_the_offset() {
    let (_server, mut connection, mut replica) = start();
    run_all(&mut connection, &["SET a 1"]);
    while replica.read_change() != "SET a 1" {}
    connection.send(&request(&[b"WAIT", b"1", b"0"]));
    while replica.read_request() != "REPLCONF GETACK *" {}
    replica.confirm();
    connection.expect_reply(b":1\r\n");
}

fn is_valkey(connection: &mut Connection) -> bool {
    ask_text(connection, "INFO server").contains("server_name:valkey")
}

fn set_large(connection: &mut Connection, key: &str, length: usize) {
    let text = vec![b'x'; length];
    connection.send(&request(&[b"SET", key.as_bytes(), &text]));
    connection.expect_reply(b"+OK\r\n");
}

fn start_large() -> (OwnServer, Connection) {
    let server = start_server();
    let mut connection = server.connect("");
    for number in 0..40 {
        set_large(&mut connection, &format!("large:{number}"), LARGE);
    }
    (server, connection)
}

fn find_places(file: &[u8]) -> Vec<(usize, char)> {
    let keys = ('a'..='w').map(|key| {
        let entry = [1, key as u8, 0xc0, 1];
        let place = file.windows(entry.len()).position(|part| part == entry);
        (place.unwrap(), key)
    });
    let mut places: Vec<_> = keys.collect();
    places.sort();
    places
}

fn start_slow_copy(server: &OwnServer, length: usize) -> (Replica, String) {
    let mut replica = Replica::connect(server, "capa eof capa psync2");
    replica.start_copy();
    let mark = replica.read_line()[5..].to_string();
    replica.stream.read_exact(&mut vec![0; length]).unwrap();
    (replica, mark)
}

fn end_slow_copy(replica: &mut Replica, mark: &str) {
    let mut file = Vec::new();
    while !file.ends_with(mark.as_bytes()) {
        let count = replica.stream.read_until(mark.as_bytes()[39], &mut file);
        assert!(count.unwrap() > 0, "closed");
    }
    replica.confirm();
}

#[test]
fn a_short_filler_waits_for_a_ping() {
    let (server, mut connection) = start_large();
    if is_valkey(&mut connection) {
        return;
    }
    ('a'..='w').for_each(|key| run_all(&mut connection, &[&format!("SET {key} 1")]));
    let (_, file) = Replica::copy(&server);
    let places = find_places(&file);
    let ((start, first), (_, last)) = (places[0], places[places.len() - 1]);
    let (mut replica, mark) = start_slow_copy(&server, start + 4);
    run_all(&mut connection, &[&format!("MSET {first} 2 {last} 2")]);
    end_slow_copy(&mut replica, &mark);
    let change = replica.read_change();
    let change = [change, replica.read_change()].join(" ");
    assert_eq!(change, format!("SELECT 0 MSET {first} 2"));
    while !replica.read_request().starts_with("PING 0") {}
    run_all(&mut connection, &["SET end 1"]);
    assert_eq!(replica.read_change(), "SET end 1");
    let text = ask_text(&mut connection, "INFO replication");
    let offset = format!("master_repl_offset:{}\r\n", replica.offset);
    assert!(text.contains(&offset), "{offset}{text}");
}

#[test]
fn the_list_grows_during_a_copy() {
    let (server, mut connection) = start_large();
    if is_valkey(&mut connection) {
        return;
    }
    let (mut replica, mark) = start_slow_copy(&server, LARGE);
    for number in 0..3 {
        set_large(&mut connection, &format!("more:{number}"), 12 * LARGE);
    }
    end_slow_copy(&mut replica, &mark);
    run_all(&mut connection, &["SET end 1"]);
    while replica.read_change() != "SET end 1" {}
    let middle = replica.offset;
    for number in 0..12 {
        set_large(&mut connection, &format!("large:{number}"), LARGE);
        replica.read_change();
    }
    let mut other = Replica::connect(&server, "capa eof capa psync2");
    other.send(&format!("PSYNC {} {}", replica.id, middle + 1));
    let line = other.read_line();
    assert!(line.starts_with("+FULLRESYNC "), "{line}");
}

#[test]
fn a_server_that_follows_ends_the_link() {
    let (_server, mut connection, mut replica) = start();
    if is_valkey(&mut connection) {
        return;
    }
    let primary = start_server();
    let line = format!("REPLICAOF 127.0.0.1 {}", primary.port());
    run(&mut connection, &line, b"+OK\r\n");
    replica.stream.read_to_end(&mut Vec::new()).unwrap();
    wait_until(|| ask_text(&mut connection, "INFO replication").contains("link_status:up"));
    let text = ask_text(&mut connection, "INFO replication");
    assert!(!text.contains(&replica.id), "{text}");
}
