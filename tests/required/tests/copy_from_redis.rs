use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, get, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const ID: &str = "0123456789012345678901234567890123456789";
const NO_VERSION: &[u8] = b"-ERR Unrecognized REPLCONF option: version\r\n";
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
            link.write([OK, NO_VERSION][usize::from(words[1] == "version")]);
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

    fn expect_confirmed(&mut self, offset: usize) {
        let expected = ["REPLCONF", "ACK", &offset.to_string()];
        while self.read_request() != expected {}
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

fn start_replica() -> Option<(OwnServer, Connection)> {
    let server = start_server();
    let mut connection = server.connect("replica: ");
    let is_valkey = info(&mut connection, "server").contains("server_name:valkey");
    (!is_valkey).then_some((server, connection))
}

#[test]
fn a_primary_that_does_not_know_the_version_is_copied() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let primary = Primary::start(&mut replica);
    let mut link = primary.accept_copy();
    link.write_counted(&file(&entry(b"text", b"new")));
    link.expect_confirmed(0);
    get(&mut replica, b"text", &bulk(b"new"));
}
