use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, array, request, run, start_server, start_server_with};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const UNKNOWN: &[u8] = b"-ERR unknown command 'HOTKEEP.FOLLOW', with args beginning with: \r\n";
const WHOLE: &[u8] = b"+FULLRESYNC 0123456789012345678901234567890123456789 100\r\n\
    $20\r\nVALKEY080\xfe\x00\xff\0\0\0\0\0\0\0\0";
const WRONG: &[u8] = b"-WRONGPASS invalid username-password pair or user is disabled.\r\n";
const NO_RIGHT: &[u8] = b"-NOPERM User weak has no permissions to run the 'psync' command\r\n";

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

fn expect_link(replica: &mut Connection, status: &str) {
    let deadline = Instant::now() + PATIENCE;
    while field(replica, "master_link_status").as_deref() != Some(status) {
        assert!(Instant::now() < deadline, "the link is not {status}");
        sleep(PAUSE);
    }
}

fn expect_first(primary: &Primary, expected: &[&str]) {
    assert_eq!(primary.accept().read_request(), expected);
}

fn expect_users(connection: &mut Connection, user: &str) {
    for name in ["masteruser", "primaryuser"] {
        run(
            connection,
            &format!("CONFIG GET {name}"),
            &array(&[name, user]),
        );
    }
}

#[test]
fn the_user_has_two_names() {
    let server = start_server();
    let mut connection = server.connect("");
    expect_users(&mut connection, "");
    for (line, user) in [
        ("CONFIG SET masteruser one", "one"),
        ("CONFIG SET PrimaryUser two masterauth secret", "two"),
        ("CONFIG SET masteruser three primaryuser four", "four"),
        ("CONFIG SET masterauth one primaryauth two", "four"),
    ] {
        run(&mut connection, line, OK);
        expect_users(&mut connection, user);
    }
    connection.send(&request(&[b"CONFIG", b"SET", b"primaryuser", b""]));
    connection.expect_reply(OK);
    expect_users(&mut connection, "");
}

#[test]
fn a_wrong_setting_beside_it_changes_nothing() {
    let server = start_server();
    let mut connection = server.connect("");
    let error = b"-ERR CONFIG SET failed (possibly related to argument 'maxmemory') - \
        argument must be a memory value\r\n";
    run(
        &mut connection,
        "CONFIG SET masteruser one maxmemory x",
        error,
    );
    let error = b"-ERR wrong number of arguments for 'config|set' command\r\n";
    run(&mut connection, "CONFIG SET masteruser", error);
    let error = b"-ERR syntax error\r\n";
    run(
        &mut connection,
        "CONFIG SET masteruser one masterauth",
        error,
    );
    expect_users(&mut connection, "");
}

#[test]
fn the_user_is_not_shown_in_the_log() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "CONFIG SET slowlog-log-slower-than 0", OK);
    for name in ["masteruser", "primaryuser"] {
        run(&mut connection, &format!("CONFIG SET {name} hidden"), OK);
        connection.send(b"SLOWLOG GET 1\r\n");
        let shown = "$10\r\n(redacted)\r\n";
        let mut log = Vec::new();
        while !log.ends_with(shown.as_bytes()) {
            log.extend(connection.receive_exactly(1));
        }
        assert!(!String::from_utf8_lossy(&log).contains("hidden"));
        connection = server.connect("");
    }
}

#[test]
fn a_user_is_sent_with_the_password() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    for (setting, expected) in [
        ("masteruser good", &["HOTKEEP.FOLLOW"][..]),
        ("masterauth secret", &["AUTH", "good", "secret"]),
        (
            "primaryuser other primaryauth word",
            &["AUTH", "other", "word"],
        ),
    ] {
        run(&mut replica, &format!("CONFIG SET {setting}"), OK);
        let primary = Primary::start(&mut replica);
        let words = primary.accept().read_request();
        assert_eq!(words[..expected.len()], *expected);
    }
    replica.send(&request(&[b"CONFIG", b"SET", b"masteruser", b""]));
    replica.expect_reply(OK);
    expect_first(&Primary::start(&mut replica), &["AUTH", "word"]);
}

#[test]
fn user_and_password_are_arguments_of_the_start() {
    for [user, password] in [
        ["--masteruser", "--primaryauth"],
        ["--primaryuser", "--masterauth"],
    ] {
        let server = start_server_with(&[user, "good", password, "secret"], &[]);
        let mut replica = server.connect("replica: ");
        expect_users(&mut replica, "good");
        if info(&mut replica, "server").contains("server_name:valkey") {
            return;
        }
        let primary = Primary::start(&mut replica);
        expect_first(&primary, &["AUTH", "good", "secret"]);
    }
}

#[test]
fn a_refused_login_is_tried_again_with_what_is_set_then() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    run(
        &mut replica,
        "CONFIG SET masteruser weak masterauth bad",
        OK,
    );
    let primary = Primary::start(&mut replica);
    let mut link = primary.accept();
    assert_eq!(link.read_request(), ["AUTH", "weak", "bad"]);
    link.write(WRONG);
    expect_link(&mut replica, "down");
    run(&mut replica, "CONFIG SET masterauth right", OK);
    let deadline = Instant::now() + PATIENCE;
    let mut link = loop {
        assert!(Instant::now() < deadline);
        let mut link = primary.accept();
        if link.read_request() == ["AUTH", "weak", "right"] {
            break link;
        }
        link.write(WRONG);
    };
    link.write(OK);
    link.lead_to_psync();
    link.write(NO_RIGHT);
    expect_link(&mut replica, "down");

    run(&mut replica, "CONFIG SET masteruser good", OK);
    let mut link = loop {
        assert!(Instant::now() < deadline);
        let mut link = primary.accept();
        if link.read_request() == ["AUTH", "good", "right"] {
            break link;
        }
        link.write(WRONG);
    };
    link.write(OK);
    link.lead_to_psync();
    link.write(WHOLE);
    expect_link(&mut replica, "up");
    run(&mut replica, "CONFIG SET masterauth changed", OK);
    assert_eq!(link.read_request()[..2], ["REPLCONF", "ACK"]);
    assert_eq!(link.read_request()[..2], ["REPLCONF", "ACK"]);
    expect_link(&mut replica, "up");
    drop(link);
    expect_first(&primary, &["AUTH", "good", "changed"]);
}
