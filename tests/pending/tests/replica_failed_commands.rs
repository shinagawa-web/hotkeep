use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, bulk, get, request, run, set, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const SHORTEST_PAUSE: Duration = Duration::from_millis(900);
const NAME: &[u8] = b"0123456789012345678901234567890123456789";
const BROKEN: [&[u8]; 4] = [b"RESTORE", b"secret", b"0", b"broken bytes"];
const BROKEN_LIBRARIES: [&[u8]; 4] = [b"FUNCTION", b"RESTORE", b"broken bytes", b"FLUSH"];
const COUNT: &str = "hotkeep_failed_commands:";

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
        let lines = [(); 5].map(|_| link.read_line());
        assert_eq!(lines[2], "HOTKEEP.FOLLOW\r\n");
        link.stream.get_mut().write_all(OK).unwrap();
        link.send(&[b"SELECT", b"0"]);
        link.send(&[b"FLUSHALL"]);
        link
    }

    fn copy(&self, value: &[u8]) -> Link {
        let mut link = self.accept();
        link.send(&[b"SET", b"text", value]);
        link.send_position(b"1");
        link.expect_confirmed("1");
        link
    }
}

impl Link {
    fn read_line(&mut self) -> String {
        let mut line = String::new();
        self.stream.read_line(&mut line).unwrap();
        line
    }

    fn send(&mut self, words: &[&[u8]]) {
        self.stream.get_mut().write_all(&request(words)).unwrap();
    }

    fn send_position(&mut self, position: &[u8]) {
        self.send(&[b"POSITION", position, NAME]);
    }

    fn expect_confirmed(&mut self, position: &str) {
        while self.read_line().trim_end() != position {
            let end = self.stream.fill_buf().unwrap();
            assert!(!end.is_empty(), "{position} is not confirmed");
        }
    }

    fn expect_dropped(mut self) {
        let mut confirmed = Vec::new();
        let _ = self.stream.read_to_end(&mut confirmed);
        assert_eq!(confirmed.escape_ascii().to_string(), "");
    }

    fn expect_refused(mut self, words: &[&[u8]], position: &[u8]) {
        let sent = [request(words), request(&[b"POSITION", position, NAME])].concat();
        self.stream.get_mut().write_all(&sent).unwrap();
        self.expect_dropped();
    }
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

fn find<'a>(text: &'a str, name: &str) -> &'a str {
    let mut lines = text.lines();
    lines.find_map(|line| line.strip_prefix(name)).unwrap()
}

fn count_failed(connection: &mut Connection) -> usize {
    let text = info(connection, "replication");
    find(&text, COUNT).parse().unwrap()
}

fn read_log(connection: &mut Connection) -> String {
    let text = info(connection, "server");
    let id = find(&text, "process_id:");
    fs::read_to_string(format!("/proc/{id}/fd/2")).unwrap()
}

fn start_replica() -> Option<(OwnServer, Connection)> {
    let server = start_server();
    let mut connection = server.connect("replica: ");
    let is_valkey = info(&mut connection, "server").contains("server_name:valkey");
    (!is_valkey).then_some((server, connection))
}

fn check_copied_again(words: &[&[u8]]) {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let primary = Primary::start(&mut replica);
    primary.copy(b"first").expect_refused(words, b"2");
    let _link = primary.copy(b"second");
    get(&mut replica, b"text", &bulk(b"second"));
    assert_eq!(count_failed(&mut replica), 1);
}

#[test]
fn a_failed_restore_leads_to_another_copy() {
    check_copied_again(&BROKEN);
}

#[test]
fn a_failed_load_of_functions_leads_to_another_copy() {
    check_copied_again(&BROKEN_LIBRARIES);
}

#[test]
fn a_failed_text_leads_to_another_copy() {
    check_copied_again(&[b"SET", b"secret", b"value", b"PXAT", b"never"]);
}

#[test]
fn a_copy_that_fails_is_not_shown_and_not_repeated_at_once() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    set(&mut replica, b"text", b"old");
    let primary = Primary::start(&mut replica);
    for words in [BROKEN, BROKEN_LIBRARIES, BROKEN] {
        let mut link = primary.accept();
        link.send(&[b"SET", b"text", b"new"]);
        let started = Instant::now();
        link.expect_refused(&words, b"1");
        get(&mut replica, b"text", &bulk(b"old"));
        drop(primary.accept());
        let passed = started.elapsed();
        assert!(passed >= SHORTEST_PAUSE, "copied again after {passed:?}");
    }
    let _link = primary.copy(b"new");
    get(&mut replica, b"text", &bulk(b"new"));
    get(&mut replica, b"secret", MISSING);
}

#[test]
fn other_errors_are_counted_and_shown_once() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    assert_eq!(count_failed(&mut replica), 0);
    let primary = Primary::start(&mut replica);
    let mut link = primary.copy(b"value");
    for position in ["2", "3", "4"] {
        link.send(&[b"LPUSH", b"text", b"hidden"]);
        link.send(&[b"HSET", b"text", b"hidden", b"1"]);
        link.send(&[b"SET", b"after", position.as_bytes()]);
        link.send_position(position.as_bytes());
        link.expect_confirmed(position);
        get(&mut replica, b"after", &bulk(position.as_bytes()));
    }
    assert_eq!(count_failed(&mut replica), 6);
    let log = read_log(&mut replica);
    for name in ["LPUSH", "HSET"] {
        let lines = log.lines().filter(|line| line.contains(name));
        assert_eq!(lines.count(), 1, "{name}: {log}");
    }
    assert!(!log.contains("hidden") && !log.contains("text"), "{log}");
}
