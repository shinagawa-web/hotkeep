use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, bulk, get, request, run, set, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const ID: &str = "0123456789012345678901234567890123456789";
const OTHER_ID: &str = "abcdefghijabcdefghijabcdefghijabcdefghij";
const SHORT_WAIT: Duration = Duration::from_millis(400);
const LONG_SCRIPT: &[u8] = b"local ending = os.clock() + 1.6 \
    while os.clock() < ending do end";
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

    fn accept_asking(&self, id: &str, next: &str) -> Link {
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
        assert_eq!(link.read_request(), ["PSYNC", id, next]);
        link
    }

    fn accept_known(&self, id: &str, offset: usize) -> Link {
        self.accept_asking(id, &(offset + 1).to_string())
    }

    fn give_copy(&self, mut link: Link, content: &[u8]) -> Link {
        link.write(format!("+FULLRESYNC {ID} 100\r\n").as_bytes());
        link.write_counted(&file(content));
        link.expect_confirmed(0);
        link
    }

    fn accept_copy(&self, content: &[u8]) -> Link {
        self.give_copy(self.accept_asking("?", "-1"), content)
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

    fn send(&mut self, changes: &[&str]) -> usize {
        let bytes = write_all(changes);
        self.write(&bytes);
        bytes.len()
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

fn write_all(changes: &[&str]) -> Vec<u8> {
    let changes = changes.iter().map(|change| {
        let words: Vec<_> = change.split(' ').map(str::as_bytes).collect();
        request(&words)
    });
    changes.collect::<Vec<_>>().concat()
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

fn start_replica() -> Option<(OwnServer, Connection)> {
    let server = start_server();
    let mut connection = server.connect("replica: ");
    let is_valkey = info(&mut connection, "server").contains("server_name:valkey");
    (!is_valkey).then_some((server, connection))
}

fn count(replica: &mut Connection, expected: &str) {
    get(replica, b"count", &bulk(expected.as_bytes()));
}

#[test]
fn the_stream_goes_on_after_a_cut() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let primary = Primary::start(&mut replica);
    let mut link = primary.accept_copy(&entry(b"text", b"old"));
    let mut offset = 100 + link.send(&["SELECT 3", "INCR count"]);
    link.send(&["REPLCONF GETACK *"]);
    link.expect_confirmed(offset);
    offset += write_all(&["REPLCONF GETACK *"]).len();
    drop(link);

    let mut link = primary.accept_known(ID, offset);
    link.write(b"+CONTINUE\r\n");
    link.expect_confirmed(offset);
    offset += link.send(&["INCR count"]);
    link.expect_confirmed(offset);
    drop(link);

    let mut link = primary.accept_known(ID, offset);
    link.write(format!("+CONTINUE {OTHER_ID}\r\n").as_bytes());
    offset += link.send(&["INCR count"]);
    link.expect_confirmed(offset);
    assert!(info(&mut replica, "replication").contains(OTHER_ID));
    drop(link);

    let link = primary.accept_known(OTHER_ID, offset);
    get(&mut replica, b"text", &bulk(b"old"));
    run(&mut replica, "SELECT 3", OK);
    count(&mut replica, "3");
    let mut link = primary.give_copy(link, &entry(b"text", b"new"));
    offset = 100 + link.send(&["INCR count"]);
    link.expect_confirmed(offset);
    get(&mut replica, b"count", MISSING);
    run(&mut replica, "SELECT 0", OK);
    get(&mut replica, b"text", &bulk(b"new"));
    count(&mut replica, "1");
}

#[test]
fn an_open_group_is_dropped_at_a_cut() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let primary = Primary::start(&mut replica);
    let mut link = primary.accept_copy(b"");
    let before = 100 + link.send(&["INCR count"]);
    link.expect_confirmed(before);
    let group = ["INCR count", "MULTI", "SELECT 3", "INCR count"];
    link.send(&group);
    link.expect_confirmed(before);
    drop(link);

    let mut link = primary.accept_known(ID, before);
    count(&mut replica, "1");
    link.write(b"+CONTINUE\r\n");
    let after = before + link.send(&group) + link.send(&["EXEC"]);
    link.expect_confirmed(after);
    count(&mut replica, "2");
    run(&mut replica, "SELECT 3", OK);
    count(&mut replica, "1");
}

#[test]
fn a_busy_primary_does_not_end_what_is_known() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let primary = Primary::start(&mut replica);
    drop(primary.accept_copy(b""));
    for answer in ["-LOADING not yet\r\n", "-NOMASTERLINK not yet\r\n"] {
        let mut link = primary.accept_known(ID, 100);
        link.write(answer.as_bytes());
        link.expect_dropped();
    }
    primary.accept_known(ID, 100);
}

#[test]
fn another_primary_is_asked_to_go_on() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let first = Primary::start(&mut replica);
    let _link = first.accept_copy(&entry(b"count", b"1"));
    let second = Primary::start(&mut replica);
    let mut link = second.accept_known(ID, 100);
    link.write(format!("+CONTINUE {OTHER_ID}\r\n").as_bytes());
    let offset = 100 + link.send(&["INCR count"]);
    link.expect_confirmed(offset);
    count(&mut replica, "2");
}

#[test]
fn nothing_is_known_after_a_time_as_a_primary() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let primary = Primary::start(&mut replica);
    let _link = primary.accept_copy(&entry(b"count", b"1"));
    run(&mut replica, "REPLICAOF NO ONE", OK);
    set(&mut replica, b"count", b"5");
    let primary = Primary::start(&mut replica);
    let _link = primary.accept_copy(&entry(b"count", b"1"));
    count(&mut replica, "1");
}

#[test]
fn nothing_is_known_after_a_copy_from_another_kind_of_primary() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let first = Primary::start(&mut replica);
    let _link = first.accept_copy(b"");
    let second = Primary::start(&mut replica);
    let mut link = second.accept();
    link.write(OK);
    link.send(&["SELECT 0", "FLUSHALL", "SET count 7"]);
    link.send(&[&format!("POSITION 5 {OTHER_ID}")]);
    assert_eq!(link.read_line(), "5");
    count(&mut replica, "7");
    drop(link);
    second.accept_asking("?", "-1");
}

#[test]
fn a_stream_that_cannot_be_applied_leads_to_a_copy() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let primary = Primary::start(&mut replica);
    for wrong in [write_all(&["NO.SUCH.COMMAND key"]), b"*x\r\n".to_vec()] {
        let mut link = primary.accept_copy(b"");
        link.write(&wrong);
        link.expect_dropped();
    }
    primary.accept_asking("?", "-1");
}

#[test]
fn an_answer_to_go_on_without_a_copy_is_refused() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let primary = Primary::start(&mut replica);
    let mut link = primary.accept_asking("?", "-1");
    link.write(format!("+CONTINUE {ID}\r\n").as_bytes());
    link.expect_dropped();
    primary.accept_asking("?", "-1");
}

#[test]
fn many_changes_at_once_arrive_and_are_known() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let primary = Primary::start(&mut replica);
    let mut link = primary.accept_copy(b"");
    let long = format!("SET text {}", "x".repeat(600_000));
    let offset = 100 + link.send(&[&*long; 12]) + link.send(&["INCR count"]);
    link.expect_confirmed(offset);
    drop(link);
    primary.accept_known(ID, offset);
    count(&mut replica, "1");
}

#[test]
fn changes_that_arrive_in_a_long_command_are_confirmed_at_once() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let primary = Primary::start(&mut replica);
    let mut link = primary.accept_copy(b"");
    let mut change = request(&[b"EVAL", LONG_SCRIPT, b"0"]);
    link.write(&change);
    sleep(SHORT_WAIT);
    change.extend(request(&[b"INCR", b"count"]));
    let offset = 100 + change.len();
    link.send(&["INCR count"]);
    link.expect_confirmed(offset);
    drop(link);
    primary.accept_known(ID, offset);
    count(&mut replica, "1");
}
