use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const LATE: i64 = 99_999_999_999_999;
const START: &[u8] = b"VALKEY081\xfa\nvalkey-ver\x059.2.2\xfa\x0erepl-stream-db\xc0\0";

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
        let deadline = Instant::now() + PATIENCE;
        let mut line = String::new();
        while line.trim_end().is_empty() {
            assert!(Instant::now() < deadline, "no line comes");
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

fn is_valkey(connection: &mut Connection) -> bool {
    ask_text(connection, "INFO server").contains("server_name:valkey")
}

fn sum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |sum, byte| {
        (0..8).fold(sum ^ u64::from(*byte), |sum, _| {
            (sum >> 1) ^ (0x95ac_9329_ac4b_c9b5 * (sum & 1))
        })
    })
}

fn sized(text: &[u8]) -> Vec<u8> {
    let length = text.len();
    let head = match length {
        0..0x40 => vec![length as u8],
        0x40..0x4000 => (length as u16 | 0x4000).to_be_bytes().to_vec(),
        _ => [&[0x80][..], &(length as u32).to_be_bytes()].concat(),
    };
    [&head, text].concat()
}

fn expect_parts(file: &[u8], start: &[u8], parts: &[Vec<u8>]) {
    let (content, end) = file.split_at(file.len() - 8);
    assert_eq!(end, sum(content).to_le_bytes());
    let content = content.strip_suffix(b"\xff").unwrap();
    assert!(content.starts_with(start), "{}", content.escape_ascii());
    for (database, part) in parts.iter().enumerate() {
        let part = [&[0xfe, database as u8], &part[..]].concat();
        let count = content.windows(part.len()).filter(|found| *found == part);
        assert_eq!(count.count(), 1, "{}", part.escape_ascii());
    }
    let length = parts.iter().map(|part| part.len() + 2).sum::<usize>();
    assert_eq!(content.len(), start.len() + length);
}

// The file of Valkey has more fields, and the members of a group are in any order.
fn expect_entries(file: &[u8], parts: &[Vec<u8>]) {
    let (content, end) = file.split_at(file.len() - 8);
    assert_eq!(end, sum(content).to_le_bytes());
    assert!(content.starts_with(&START[..9]));
    assert!(content.ends_with(b"\xff"));
    let sorted = |bytes: &[u8]| {
        let mut bytes = bytes.to_vec();
        bytes.sort();
        bytes
    };
    for (database, part) in parts.iter().enumerate() {
        let is_late = u8::from(part[0] == 0xfc);
        let head = [0xfe, database as u8, 0xfb, 1, is_late];
        let place = content.windows(5).position(|found| found == head).unwrap();
        let entry = &content[place + 5..];
        if part[0] == 1 {
            assert!(entry.starts_with(b"\x12\x01k"));
            continue;
        }
        let entry = &entry[..part.len()];
        assert_eq!(entry[0], part[0], "{}", entry.escape_ascii());
        let shown = format!("{}: {}", part.escape_ascii(), entry.escape_ascii());
        assert!(sorted(entry) == sorted(part), "{shown}");
    }
}

fn expect_keys(connection: &mut Connection, file: &[u8], parts: &[Vec<u8>]) {
    if is_valkey(connection) {
        expect_entries(file, parts);
    } else {
        expect_parts(file, START, parts);
    }
}

// Valkey writes small groups and long texts in a shorter form, until it is told not to.
fn start_plain() -> (OwnServer, Connection) {
    let server = start_server();
    let mut connection = server.connect("");
    if is_valkey(&mut connection) {
        for name in [
            "hash-max-listpack-entries 0",
            "set-max-listpack-entries 0",
            "set-max-intset-entries 0",
            "zset-max-listpack-entries 0",
            "rdbcompression no",
        ] {
            run(&mut connection, &format!("CONFIG SET {name}"), OK);
        }
    }
    (server, connection)
}

fn put(connection: &mut Connection, database: usize, words: &[&[u8]]) {
    run(connection, &format!("SELECT {database}"), OK);
    connection.send(&[request(words), request(&[b"PING"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(b"+PONG\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    assert!(!reply.starts_with(b"-"), "{}", reply.escape_ascii());
}

fn put_line(connection: &mut Connection, database: usize, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    put(connection, database, &words);
}

fn expect_file(lines: &[(&str, &[u8])]) {
    let (server, mut connection) = start_plain();
    for (database, (line, _)) in lines.iter().enumerate() {
        put_line(&mut connection, database, line);
    }
    let parts: Vec<_> = lines.iter().map(|(_, part)| part.to_vec()).collect();
    let (_, file) = Replica::copy(&server);
    expect_keys(&mut connection, &file, &parts);
}

#[test]
fn an_empty_file_with_a_mark_and_with_a_length() {
    let server = start_server();
    let is_valkey = is_valkey(&mut server.connect(""));
    for options in ["capa eof capa psync2", "capa psync2", "capa EOF"] {
        let mut replica = Replica::connect(&server, options);
        replica.start_copy();
        let file = replica.read_file();
        assert!(file.starts_with(b"VALKEY"));
        if is_valkey {
            expect_entries(&file, &[]);
        } else {
            expect_parts(&file, START, &[]);
        }
    }
}

#[test]
fn a_file_with_a_length_is_the_same_as_one_with_a_mark() {
    let server = start_server();
    let mut connection = server.connect("");
    let is_valkey = is_valkey(&mut connection);
    for number in 0..40 {
        let text = vec![b'x'; number * 5_000];
        put(
            &mut connection,
            0,
            &[b"SET", format!("key:{number}").as_bytes(), &text],
        );
    }
    let (_, marked) = Replica::copy(&server);
    let mut replica = Replica::connect(&server, "capa psync2");
    replica.start_copy();
    let counted = replica.read_file();
    replica.confirm();
    if is_valkey {
        expect_entries(&marked, &[]);
        expect_entries(&counted, &[]);
    } else {
        assert!(marked == counted);
    }
}

#[test]
fn texts() {
    expect_file(&[
        ("SET k text", b"\0\x01k\x04text"),
        ("SET 12 -5", b"\0\xc0\x0c\xc0\xfb"),
        ("SET k 1000", b"\0\x01k\xc1\xe8\x03"),
        ("SET k -100000", b"\0\x01k\xc2\x60\x79\xfe\xff"),
        ("SET k 3000000000", b"\0\x01k\x0a3000000000"),
        ("SET k 007", b"\0\x01k\x03007"),
        (
            "SET k v PXAT 99999999999999",
            b"\xfc\xff\x3f\x7a\x10\xf3\x5a\0\0\0\x01k\x01v",
        ),
    ]);
}

#[test]
fn long_texts() {
    let (server, mut connection) = start_plain();
    let texts = [63, 64, 16_383, 16_384].map(|length| vec![b'x'; length]);
    for (database, text) in texts.iter().enumerate() {
        put(&mut connection, database, &[b"SET", b"k", text]);
    }
    let parts = texts.map(|text| [&b"\0\x01k"[..], &sized(&text)].concat());
    let (_, file) = Replica::copy(&server);
    expect_keys(&mut connection, &file, &parts);
}

#[test]
fn groups() {
    expect_file(&[
        ("RPUSH k a 7 b", b"\x01\x01k\x03\x01a\xc0\x07\x01b"),
        ("SADD k a", b"\x02\x01k\x01\x01a"),
        ("SADD k 300", b"\x02\x01k\x01\xc1\x2c\x01"),
        ("HSET k f 1 g w", b"\x04\x01k\x02\x01f\xc0\x01\x01g\x01w"),
        (
            "ZADD k 1.5 a 2 b",
            b"\x05\x01k\x02\x01a\0\0\0\0\0\0\xf8\x3f\x01b\0\0\0\0\0\0\0\x40",
        ),
    ]);
}

#[test]
fn a_hash_with_an_expiring_field() {
    let (server, mut connection) = start_plain();
    put_line(&mut connection, 0, "HSET k f v g w");
    put_line(
        &mut connection,
        0,
        &format!("HPEXPIREAT k {LATE} FIELDS 1 f"),
    );
    let (_, file) = Replica::copy(&server);
    let late = LATE.to_le_bytes();
    let without = (-1i64).to_le_bytes();
    let first = [b"\x01f\x01v", &late[..]].concat();
    let second = [b"\x01g\x01w", &without[..]].concat();
    let part = [b"\x16\x01k\x02", &first[..], &second].concat();
    expect_keys(&mut connection, &file, &[part]);
}

#[test]
fn large_groups_are_whole() {
    let (server, mut connection) = start_plain();
    let names: Vec<_> = (0..1_000)
        .map(|number| format!("member:{number}"))
        .collect();
    let words = |start: &[&'static str]| -> Vec<String> {
        let start = start.iter().map(|word| word.to_string());
        start.chain(names.iter().cloned()).collect()
    };
    let numbers = (0..600).map(|number| number.to_string());
    let whole = ["SADD", "k"].map(String::from).into_iter().chain(numbers);
    for (database, line) in [words(&["SADD", "k"]), whole.collect()].iter().enumerate() {
        put_line(&mut connection, database, &line.join(" "));
    }
    let (_, file) = Replica::copy(&server);
    for name in &names {
        let name = sized(name.as_bytes());
        assert!(file.windows(name.len()).any(|part| part == name));
    }
    let count = b"\x02\x01k\x42\x58";
    assert!(file.windows(count.len()).any(|part| part == count));
    assert_eq!(
        file[file.len() - 8..],
        sum(&file[..file.len() - 8]).to_le_bytes()
    );
}

#[test]
fn a_stream_with_entries_of_other_names() {
    let pack = b"\x20\0\0\0\x10\0\x02\x01\0\x01\x01\x01\x81f\x02\0\x01";
    let first = b"\x02\x01\0\x01\0\x01\x81v\x02\x04\x01";
    let second = b"\0\x01\x01\x01\x01\x01\x01\x01\x81g\x02\x05\x01\x06\x01\xff";
    let mut pack = [&pack[..], first, second].concat();
    pack[0] = pack.len() as u8;
    pack[4] = 17;
    let id = b"\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\x01";
    let (server, mut connection) = start_plain();
    let mut length = [&[0x80, 0, 0, 0][..], &[pack.len() as u8]].concat();
    if is_valkey(&mut connection) {
        length.drain(..4);
    }
    let end = b"\x02\x02\x02\x01\x01\0\0\x02\0";
    let part = [&b"\x15\x01k\x01\x10"[..], id, &length, &pack, end].concat();
    put_line(&mut connection, 0, "XADD k 1-1 f v");
    put_line(&mut connection, 0, "XADD k 2-2 g 5");
    let (_, file) = Replica::copy(&server);
    expect_keys(&mut connection, &file, &[part]);
}

#[test]
fn functions_come_before_the_keys() {
    let (server, mut connection) = start_plain();
    let text = b"#!lua name=lib\nredis.register_function('f', function() return 1 end)";
    put(&mut connection, 0, &[b"FUNCTION", b"LOAD", text]);
    put_line(&mut connection, 0, "SET k v");
    let is_valkey = is_valkey(&mut connection);
    let (_, file) = Replica::copy(&server);
    let key = b"\0\x01k\x01v".to_vec();
    if is_valkey {
        let library = [b"\xf5", &sized(text)[..]].concat();
        let place = |part: &[u8]| file.windows(part.len()).position(|found| found == part);
        assert!(place(&library).unwrap() < place(&key).unwrap());
        expect_entries(&file, &[key]);
    } else {
        let start = [START, b"\xf5", &sized(text)].concat();
        expect_parts(&file, &start, &[key]);
    }
}

#[test]
fn a_hash_with_paths_is_left_out() {
    let server = start_server();
    let mut connection = server.connect("");
    if is_valkey(&mut connection) {
        return;
    }
    put_line(&mut connection, 0, "SET k v");
    put_line(&mut connection, 1, "PHSET p a/b FIELDS 1 f 1");
    let (_, file) = Replica::copy(&server);
    expect_parts(&file, START, &[b"\0\x01k\x01v".to_vec(), Vec::new()]);
}

#[test]
fn the_file_names_the_database_of_the_stream() {
    let (server, mut connection) = start_plain();
    let _first = Replica::copy(&server);
    put_line(&mut connection, 3, "SET k v");
    let (replica, file) = Replica::copy(&server);
    assert!(replica.offset > 0);
    if is_valkey(&mut connection) {
        let field = b"\x0erepl-stream-db\xc0\x03";
        assert!(file.windows(field.len()).any(|part| part == field));
        return;
    }
    let start = [&START[..START.len() - 1], b"\x03"].concat();
    assert!(file.starts_with(&start), "{}", file.escape_ascii());
}
