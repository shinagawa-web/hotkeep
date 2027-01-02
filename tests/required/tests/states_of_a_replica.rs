use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const UNKNOWN: &[u8] = b"-ERR unknown command 'HOTKEEP.FOLLOW', with args beginning with: \r\n";
const ID: &str = "0123456789012345678901234567890123456789";
const FILE: &[u8] = b"VALKEY080\xfe\x00\xff\0\0\0\0\0\0\0\0";
const SHORT_WAIT: Duration = Duration::from_millis(1100);

struct Primary {
    listener: TcpListener,
}

struct Link {
    stream: BufReader<TcpStream>,
}

impl Primary {
    fn listen() -> Primary {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        Primary { listener }
    }

    fn port(&self) -> u16 {
        self.listener.local_addr().unwrap().port()
    }

    fn start(replica: &mut Connection) -> Primary {
        let primary = Primary::listen();
        let port = primary.port();
        run(replica, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
        primary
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
        Link {
            stream: BufReader::new(stream),
        }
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

    fn lead_to_psync(&mut self) {
        assert_eq!(self.read_request()[0], "HOTKEEP.FOLLOW");
        self.write(UNKNOWN);
        for name in ["PING", "REPLCONF", "REPLCONF", "REPLCONF"] {
            assert_eq!(self.read_request()[0], name);
            self.write(OK);
        }
        assert_eq!(self.read_request()[0], "PSYNC");
    }

    fn start_copy(&mut self) {
        self.lead_to_psync();
        self.write(format!("+FULLRESYNC {ID} 100\r\n").as_bytes());
    }

    fn give_file(&mut self) {
        self.write(format!("${}\r\n", FILE.len()).as_bytes());
        self.write(FILE);
    }

    fn expect_confirmed(&mut self, offset: &str) {
        while self.read_request() != ["REPLCONF", "ACK", offset] {}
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

fn start_replica() -> Option<(OwnServer, Connection)> {
    let server = start_server();
    let mut connection = server.connect("replica: ");
    let is_valkey = info(&mut connection, "server").contains("server_name:valkey");
    (!is_valkey).then_some((server, connection))
}

fn field(connection: &mut Connection, name: &str) -> Option<String> {
    let text = info(connection, "replication");
    let mut fields = text.lines().filter_map(|line| line.split_once(':'));
    let found = fields.find(|(field, _)| *field == name);
    found.map(|(_, value)| value.into())
}

fn number(connection: &mut Connection, name: &str) -> i64 {
    let value = field(connection, name);
    value
        .unwrap_or_else(|| panic!("no {name}"))
        .parse()
        .unwrap()
}

fn expect_role(connection: &mut Connection, port: u16, state: &str, offset: i64) {
    let deadline = Instant::now() + PATIENCE;
    let length = state.len();
    let expected = format!(
        "*5\r\n$5\r\nslave\r\n$9\r\n127.0.0.1\r\n:{port}\r\n${length}\r\n{state}\r\n:{offset}\r\n"
    );
    loop {
        connection.send(b"ROLE\r\n");
        let mut role = Vec::new();
        while role.iter().filter(|byte| **byte == b'\n').count() < 9 {
            role.extend(connection.receive_exactly(1));
        }
        if role == expected.as_bytes() {
            return;
        }
        let role = role.escape_ascii();
        assert!(Instant::now() < deadline, "{role} and not {state} {offset}");
        sleep(PAUSE);
    }
}

fn expect_down(replica: &mut Connection) {
    assert_eq!(field(replica, "master_link_status").unwrap(), "down");
    assert_eq!(number(replica, "master_last_io_seconds_ago"), -1);
}

fn fill(address: SocketAddr) -> Vec<TcpStream> {
    let limit = Duration::from_millis(200);
    let streams = (0..10_000).map(|_| TcpStream::connect_timeout(&address, limit));
    streams.map_while(Result::ok).collect()
}

#[test]
fn the_states_from_the_first_step_to_the_end() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let primary = Primary::start(&mut replica);
    let port = primary.port();
    let mut link = primary.accept();
    expect_role(&mut replica, port, "handshake", -1);
    expect_down(&mut replica);
    assert_eq!(number(&mut replica, "master_sync_in_progress"), 0);
    assert_eq!(number(&mut replica, "master_link_down_since_seconds"), -1);

    link.start_copy();
    expect_role(&mut replica, port, "sync", -1);
    expect_down(&mut replica);
    assert_eq!(number(&mut replica, "master_sync_in_progress"), 1);

    link.give_file();
    expect_role(&mut replica, port, "connected", 100);
    assert_eq!(number(&mut replica, "master_sync_in_progress"), 0);
    assert_eq!(number(&mut replica, "slave_read_repl_offset"), 100);
    assert_eq!(field(&mut replica, "master_link_down_since_seconds"), None);
    sleep(SHORT_WAIT);
    assert!(number(&mut replica, "master_last_io_seconds_ago") >= 1);
    link.write(&request(&[b"PING"]));
    link.expect_confirmed("114");
    assert_eq!(number(&mut replica, "master_last_io_seconds_ago"), 0);
    assert_eq!(number(&mut replica, "slave_read_repl_offset"), 114);

    drop(primary);
    drop(link);
    expect_role(&mut replica, port, "connect", -1);
    expect_down(&mut replica);
    assert!(number(&mut replica, "master_link_down_since_seconds") >= 0);
    assert_eq!(number(&mut replica, "slave_repl_offset"), 114);
    sleep(SHORT_WAIT);
    assert!(number(&mut replica, "master_link_down_since_seconds") >= 1);
}

#[test]
fn a_primary_that_does_not_answer_is_still_being_connected() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let primary = Primary::listen();
    let port = primary.port();
    let _streams = fill(primary.listener.local_addr().unwrap());
    run(&mut replica, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
    expect_role(&mut replica, port, "connecting", -1);
}

#[test]
fn the_offset_stays_when_the_replica_becomes_a_primary() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let primary = Primary::start(&mut replica);
    let mut link = primary.accept();
    link.start_copy();
    link.give_file();
    link.expect_confirmed("0");
    expect_role(&mut replica, primary.port(), "connected", 100);
    run(&mut replica, "REPLICAOF NO ONE", OK);
    run(
        &mut replica,
        "ROLE",
        b"*3\r\n$6\r\nmaster\r\n:100\r\n*0\r\n",
    );
    assert_eq!(number(&mut replica, "master_repl_offset"), 100);
    assert_ne!(field(&mut replica, "master_replid").unwrap(), ID);
    assert_eq!(field(&mut replica, "master_last_io_seconds_ago"), None);
}

#[test]
fn a_replica_of_the_replica_learns_the_offset_that_stays() {
    let Some((server, mut replica)) = start_replica() else {
        return;
    };
    let other_server = start_server();
    let mut other = other_server.connect("replica of the replica: ");
    let primary = Primary::start(&mut replica);
    let mut link = primary.accept();
    link.start_copy();
    link.give_file();
    expect_role(&mut replica, primary.port(), "connected", 100);
    let port = server.port();
    run(&mut other, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
    let deadline = Instant::now() + PATIENCE;
    while field(&mut other, "master_link_status").unwrap() != "up" {
        assert!(Instant::now() < deadline, "the replica is not connected");
        sleep(PAUSE);
    }
    run(&mut replica, "REPLICAOF NO ONE", OK);
    expect_role(&mut other, port, "connected", 100);
}
