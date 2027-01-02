use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, bulk, get, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const SHORT_PAUSE: Duration = Duration::from_micros(100);
const ID: &str = "0123456789012345678901234567890123456789";
const UNKNOWN: &[u8] = b"-ERR unknown command 'HOTKEEP.FOLLOW', with args beginning with: \r\n";
const FILE: &[u8] = b"$18\r\nVALKEY080\xff\0\0\0\0\0\0\0\0";
const NO_LOGIN: &[u8] = b"-NOAUTH Authentication required.\r\n";
const ASK: [&[u8]; 3] = [b"REPLCONF", b"GETACK", b"*"];
const LONG_LINE: usize = 2000;
const LARGE: usize = 300 * 1024;
const SLOW: &str = "local start = os.clock()
while os.clock() < start + 1.2 do end";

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

    fn connect(&self) -> Link {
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
        Link {
            stream: BufReader::new(stream),
        }
    }

    fn accept(&self) -> Link {
        let mut link = self.connect();
        link.expect(&["HOTKEEP.FOLLOW"]);
        link
    }

    fn accept_question(&self) -> Link {
        let mut link = self.accept();
        link.write(UNKNOWN);
        link.expect(&["PING"]);
        for _ in 0..3 {
            link.write(OK);
            link.expect(&["REPLCONF"]);
        }
        link.write(OK);
        link.expect(&["PSYNC", "?", "-1"]);
        link
    }

    fn accept_copy(&self) -> Link {
        let mut link = self.accept_question();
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

    fn expect(&mut self, words: &[&str]) {
        let sent = self.read_request();
        assert_eq!(&sent[..words.len()], words);
    }

    fn write_apart<'a>(&mut self, pieces: impl IntoIterator<Item = &'a [u8]>) {
        for piece in pieces {
            self.write(piece);
            self.wait_until_taken();
        }
    }

    fn wait_until_taken(&self) {
        let stream = self.stream.get_ref();
        let ports = [stream.local_addr(), stream.peer_addr()];
        let ports = ports.map(|address| address.unwrap().port());
        let [own, other] = ports.map(|port| format!("0100007F:{port:04X}"));
        let deadline = Instant::now() + PATIENCE;
        while waiting_bytes(&own, &other)[0] + waiting_bytes(&other, &own)[1] > 0 {
            assert!(Instant::now() < deadline, "the replica does not read");
            sleep(SHORT_PAUSE);
        }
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

fn waiting_bytes(from: &str, to: &str) -> [u64; 2] {
    let sockets = fs::read_to_string("/proc/net/tcp").unwrap();
    let mut sockets = sockets.lines().map(|line| line.split_whitespace());
    let socket = sockets.find(|words| words.clone().skip(1).take(2).eq([from, to]));
    let queues = socket.expect("the replica has left").nth(4).unwrap();
    let (sent, received) = queues.split_once(':').unwrap();
    [sent, received].map(|count| u64::from_str_radix(count, 16).unwrap())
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

fn start_copied() -> Option<(OwnServer, Connection, Link)> {
    let (server, mut replica) = start_replica()?;
    let mut link = Primary::start(&mut replica).accept_copy();
    link.write(FILE);
    link.expect_confirmed(0);
    Some((server, replica, link))
}

fn offset_after(changes: &[&[u8]]) -> usize {
    100 + changes.concat().len()
}

#[test]
fn a_transaction_over_two_databases_arrives_as_a_whole() {
    let Some((_server, mut replica, mut link)) = start_copied() else {
        return;
    };
    let changes: [&[&[u8]]; 6] = [
        &[b"SELECT", b"0"],
        &[b"multi"],
        &[b"SET", b"one", b"1"],
        &[b"SELECT", b"5"],
        &[b"SET", b"two", b"2"],
        &[b"exec"],
    ];
    let changes = changes.map(request);
    link.write(&changes[0]);
    link.expect_confirmed(offset_after(&[&changes[0]]));
    link.write_apart([&*changes[1..5].concat()]);
    link.expect_confirmed(offset_after(&[&changes[0]]));
    get(&mut replica, b"one", MISSING);
    link.write(&[&*changes[5], &request(&ASK)].concat());
    link.expect_confirmed(offset_after(&[&changes.concat()]));
    get(&mut replica, b"one", &bulk(b"1"));
    get(&mut replica, b"two", MISSING);
    run(&mut replica, "SELECT 5", OK);
    get(&mut replica, b"two", &bulk(b"2"));
}

#[test]
fn a_slow_change_is_confirmed_after_it() {
    let Some((_server, mut replica, mut link)) = start_copied() else {
        return;
    };
    let change = request(&[b"EVAL", SLOW.as_bytes(), b"0", &[b'x'; LARGE]]);
    link.write(&change);
    link.expect_confirmed(offset_after(&[&change]));
    assert_eq!(read_log(&mut replica), "");
}

#[test]
fn a_change_that_cannot_be_applied_leads_to_another_copy() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let primary = Primary::start(&mut replica);
    let mut link = primary.accept_copy();
    link.write(FILE);
    link.expect_confirmed(0);
    link.write(&request(&[b"NOSUCHCHANGE", b"one"]));
    link.expect_dropped();
    let log = read_log(&mut replica);
    let line = "the replica could not apply a command: NOSUCHCHANGE\n";
    assert!(log.contains(line), "{log}");
    let mut link = primary.accept_copy();
    link.write(FILE);
    link.expect_confirmed(0);
}

#[test]
fn the_password_is_sent_first() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    run(&mut replica, "CONFIG SET masterauth secret", OK);
    let primary = Primary::start(&mut replica);
    let mut link = primary.connect();
    link.expect(&["AUTH", "secret"]);
    link.write(OK);
    link.expect(&["HOTKEEP.FOLLOW"]);
    link.write(UNKNOWN);
    link.expect(&["PING"]);
}

#[test]
fn a_primary_that_wants_a_password_is_asked_again() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let primary = Primary::start(&mut replica);
    let mut link = primary.accept();
    link.write(UNKNOWN);
    link.expect(&["PING"]);
    link.write(NO_LOGIN);
    link.expect(&["REPLCONF", "listening-port"]);
    link.write(NO_LOGIN);
    link.expect_dropped();
    primary.accept();
}

#[test]
fn other_answers_than_a_whole_copy_are_tried_again() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let primary = Primary::start(&mut replica);
    drop(primary.accept_question());
    let goes_on = format!("+CONTINUE {ID}");
    let long = "x".repeat(LONG_LINE);
    let answers = [
        "+CONTINUE",
        &goes_on,
        "-NOMASTERLINK no link",
        "-LOADING the data",
        "-ERR not now",
        "+OTHER",
        "+FULLRESYNC short 100",
        "+FULL\rRESYNC",
        &long,
    ];
    for answer in answers {
        let mut link = primary.accept_question();
        link.write(format!("{answer}\r\n").as_bytes());
        link.expect_dropped();
    }
    let mut link = primary.accept_copy();
    link.write(FILE);
    link.expect_confirmed(0);
}
