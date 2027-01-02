use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, bulk, get, request, run, set, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const SHORTEST_PAUSE: Duration = Duration::from_millis(900);
const ID: &str = "0123456789012345678901234567890123456789";
const MARK: &[u8] = b"abcdefghijabcdefghijabcdefghijabcdefghij";
const UNKNOWN: &[u8] = b"-ERR unknown command 'HOTKEEP.FOLLOW', with args beginning with: \r\n";
const START: &[u8] = b"VALKEY080\xfe\x00";
const END: &[u8] = b"\xff\0\0\0\0\0\0\0\0";

struct Primary {
    listener: TcpListener,
}

struct Link {
    stream: BufReader<TcpStream>,
}

impl Primary {
    fn start(replica: &mut Connection) -> Primary {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        run(replica, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
        Primary { listener }
    }

    fn accept(&self) -> Link {
        let deadline = Instant::now() + PATIENCE;
        let stream = loop {
            if let Ok((stream, _)) = self.listener.accept() {
                break stream;
            }
            assert!(Instant::now() < deadline, "the replica does not connect");
            sleep(PAUSE);
        };
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        let mut link = Link {
            stream: BufReader::new(stream),
        };
        assert_eq!(link.read_request()[0], "HOTKEEP.FOLLOW");
        link
    }

    fn accept_copy(&self) -> Link {
        let mut link = self.accept();
        link.write(UNKNOWN);
        assert_eq!(link.read_request(), ["PING"]);
        link.write(b"+PONG\r\n");
        for words in [
            &["REPLCONF", "listening-port"][..],
            &["REPLCONF", "capa", "eof", "capa", "psync2"],
            &["REPLCONF", "version", "9.2.2"],
        ] {
            let sent = link.read_request();
            assert_eq!(&sent[..words.len()], words);
            link.write(OK);
        }
        assert_eq!(link.read_request(), ["PSYNC", "?", "-1"]);
        link.write(format!("\n+FULLRESYNC {ID} 100\r\n\n").as_bytes());
        link
    }
}

impl Link {
    fn read_line(&mut self) -> String {
        let mut line = String::new();
        self.stream.read_line(&mut line).unwrap();
        line.trim_end().into()
    }

    fn read_request(&mut self) -> Vec<String> {
        let count = self.read_line()[1..].parse().unwrap();
        let mut words = Vec::new();
        for _ in 0..count {
            self.read_line();
            words.push(self.read_line());
        }
        words
    }

    fn write(&mut self, bytes: &[u8]) {
        self.stream.get_mut().write_all(bytes).unwrap();
    }

    fn write_counted(&mut self, file: &[u8]) {
        self.write(format!("${}\r\n", file.len()).as_bytes());
        self.write(file);
    }

    fn write_marked(&mut self, file: &[u8]) {
        self.write(&[b"$EOF:", MARK, b"\r\n", file, MARK].concat());
    }

    fn expect_confirmed(&mut self, offset: usize) {
        let expected = ["REPLCONF", "ACK", &offset.to_string()];
        while self.read_request() != expected {}
    }

    fn expect_dropped(mut self) {
        let mut rest = Vec::new();
        let _ = self.stream.read_to_end(&mut rest);
        assert_eq!(rest.escape_ascii().to_string(), "");
    }
}

fn text(bytes: &[u8]) -> Vec<u8> {
    [&[bytes.len() as u8], bytes].concat()
}

fn entry(key: &[u8], value: &[u8]) -> Vec<u8> {
    [&[0], &*text(key), &*text(value)].concat()
}

fn file(content: &[u8]) -> Vec<u8> {
    [START, content, END].concat()
}

fn info(connection: &mut Connection, section: &str) -> String {
    connection.send(&request(&[b"INFO", section.as_bytes()]));
    let mut start = Vec::new();
    while !start.ends_with(b"\r\n") {
        start.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&start[1..start.len() - 2]).unwrap();
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap()
}

fn read_log(connection: &mut Connection) -> String {
    let text = info(connection, "server");
    let mut lines = text.lines();
    let id = lines.find_map(|line| line.strip_prefix("process_id:"));
    fs::read_to_string(format!("/proc/{}/fd/2", id.unwrap())).unwrap()
}

fn start_replica() -> Option<(OwnServer, Connection)> {
    let server = start_server();
    let mut connection = server.connect("replica: ");
    let is_valkey = info(&mut connection, "server").contains("server_name:valkey");
    (!is_valkey).then_some((server, connection))
}

fn check_copy(write: fn(&mut Link, &[u8])) {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    set(&mut replica, b"old", b"1");
    let primary = Primary::start(&mut replica);
    let mut link = primary.accept_copy();
    let ending = [&b"\xfc"[..], &4_000_000_000_000_u64.to_le_bytes()].concat();
    let other = [b"\xfe\x03", &*entry(b"three", b"3")].concat();
    let content = [entry(b"text", b"new"), ending, entry(b"end", b"2"), other];
    write(&mut link, &file(&content.concat()));
    link.expect_confirmed(0);
    get(&mut replica, b"old", MISSING);
    get(&mut replica, b"text", &bulk(b"new"));
    run(&mut replica, "PEXPIRETIME end", b":4000000000000\r\n");

    let changes: [&[&[u8]]; 4] = [
        &[b"SELECT", b"3"],
        &[b"append", b"three", b"4"],
        &[b"PING"],
        &[b"REPLCONF", b"GETACK", b"*"],
    ];
    let changes = changes.map(request);
    link.write(&changes.concat());
    link.expect_confirmed(100 + changes[..3].concat().len());
    link.expect_confirmed(100 + changes.concat().len());
    run(&mut replica, "SELECT 3", OK);
    get(&mut replica, b"three", &bulk(b"34"));
}

#[test]
fn a_counted_file_and_the_changes_after_it_arrive() {
    check_copy(Link::write_counted);
}

#[test]
fn a_marked_file_and_the_changes_after_it_arrive() {
    check_copy(Link::write_marked);
}

#[test]
fn a_cut_in_the_file_keeps_the_old_data() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    set(&mut replica, b"text", b"old");
    let primary = Primary::start(&mut replica);
    let whole = file(&entry(b"text", b"new"));
    let mut link = primary.accept_copy();
    link.write(format!("${}\r\n", whole.len()).as_bytes());
    link.write(&whole[..whole.len() - 1]);
    drop(link);
    let mut link = primary.accept_copy();
    get(&mut replica, b"text", &bulk(b"old"));
    link.write_counted(&whole);
    link.expect_confirmed(0);
    get(&mut replica, b"text", &bulk(b"new"));
}

#[test]
fn a_file_that_cannot_be_taken_keeps_the_old_data_and_is_shown_once() {
    let new = entry(b"text", b"new");
    let library = [b"\xf5", &*text(b"#!lua name=broken\nno lua")].concat();
    let wrong_sum = [START, &new, b"\xff\x01\0\0\0\0\0\0\0"].concat();
    let files = [
        file(&[&*new, b"\xfe\x10", &new].concat()),
        file(&[&*new, b"\x07\x01a\x01b"].concat()),
        file(&[library, new.clone()].concat()),
        wrong_sum.clone(),
        wrong_sum,
    ];
    scope(|scope| {
        for (pair, shown) in files.windows(2).zip([2, 2, 2, 1]) {
            scope.spawn(move || refuse_files(pair, shown));
        }
    });
}

fn refuse_files(files: &[Vec<u8>], shown: usize) {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    set(&mut replica, b"text", b"old");
    let primary = Primary::start(&mut replica);
    for file in files {
        let mut link = primary.accept_copy();
        let started = Instant::now();
        link.write_counted(file);
        link.expect_dropped();
        get(&mut replica, b"text", &bulk(b"old"));
        drop(primary.accept());
        let passed = started.elapsed();
        assert!(passed >= SHORTEST_PAUSE, "copied again after {passed:?}");
    }
    let log = read_log(&mut replica);
    let lines = log.lines().filter(|line| line.contains("the copy"));
    assert_eq!(lines.count(), shown, "{log}");
}

#[test]
fn another_refusal_is_tried_again() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let primary = Primary::start(&mut replica);
    let mut link = primary.accept();
    link.write(b"-ERR not now\r\n");
    link.expect_dropped();
    primary.accept();
}
