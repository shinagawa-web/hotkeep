use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, get, request, run, set, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const SHORT_PAUSE: Duration = Duration::from_micros(100);
const BYTE_PAUSE: Duration = Duration::from_millis(1);
const ID: &str = "0123456789012345678901234567890123456789";
const UNKNOWN: &[u8] = b"-ERR unknown command 'HOTKEEP.FOLLOW', with args beginning with: \r\n";
const MARK: &[u8] = b"aabaabaabaabaabaabaabaabaabaabaabaabaabz";
const END: &[u8] = b"\xff\0\0\0\0\0\0\0\0";
const END_LENGTH: usize = 10;
const WITH_GROUPS: &[u8] = b"\
    \x15\x01\x10\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x01\x40\x54\
    \x54\x00\x00\x00\x22\x00\x03\x01\x02\x01\x01\x01\x81\x66\x02\x00\x01\x03\x01\x00\x01\
    \x00\x01\x81\x76\x02\x04\x01\x02\x01\x00\x01\x04\x01\x81\x77\x02\x04\x01\x03\x01\x01\
    \x01\x00\x01\x81\x78\x02\x04\x01\x00\x01\x01\x01\x01\x01\x02\x01\x81\x67\x02\xc1\x2c\
    \x02\x81\x68\x02\xdf\xf9\x02\x08\x01\x02\x01\x02\x01\x00\x01\x81\x79\x02\x04\x01\xff\
    \x03\x03\x01\x01\x05\x02\x01\x05\x02\x01\x67\x02\x02\x81\xff\xff\xff\xff\xff\xff\xff\
    \xff\x01\x00\x00\x00\x00\x00\x00\x00\x02\x00\x00\x00\x00\x00\x00\x00\x02\x4c\x0f\xa7\
    \xd3\xa2\x01\x00\x00\x01\x02\x01\x63\x4c\x0f\xa7\xd3\xa2\x01\x00\x00\x4c\x0f\xa7\xd3\
    \xa2\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x02\x00\x00\x00\x00\x00\x00\x00\x02\
    \x01\x64\x4d\x0f\xa7\xd3\xa2\x01\x00\x00\xff\xff\xff\xff\xff\xff\xff\xff\x00\x01\x68\
    \x03\x01\x81\xff\xff\xff\xff\xff\xff\xff\xff\x00\x00\x51\x00\x17\xc5\x3d\x97\xf5\xed\
    \xf9\xa0";
const LIBRARY: &str = "#!lua name=copied\n\
    redis.register_function{function_name='one', \
    callback=function() return 1 end, flags={'no-writes'}}";
const FAR: u64 = 4_000_000_000_000;
const LARGE: usize = 3 * 512 * 1024;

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
        stream.set_nodelay(true).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        let mut link = Link {
            stream: BufReader::new(stream),
        };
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

    fn write_counted(&mut self, file: &[u8]) {
        self.write(format!("${}\r\n", file.len()).as_bytes());
        self.write(file);
    }

    fn write_apart<'a>(&mut self, pieces: impl IntoIterator<Item = &'a [u8]>) {
        for piece in pieces {
            self.write(piece);
            self.wait_until_taken();
        }
    }

    fn write_slowly(&mut self, bytes: &[u8]) {
        for byte in bytes.chunks(1) {
            self.write(byte);
            sleep(BYTE_PAUSE);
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

fn text(bytes: &[u8]) -> Vec<u8> {
    [&[bytes.len() as u8], bytes].concat()
}

fn entry(kind: u8, key: &str, value: &[u8]) -> Vec<u8> {
    [&[kind], &*text(key.as_bytes()), value].concat()
}

fn file_from(start: &[u8], content: &[Vec<u8>]) -> Vec<u8> {
    [start, &content.concat(), END].concat()
}

fn file(content: &[Vec<u8>]) -> Vec<u8> {
    file_from(b"VALKEY080", content)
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

fn copy(replica: &mut Connection, file: &[u8]) {
    let primary = Primary::start(replica);
    let mut link = primary.accept_copy();
    link.write_counted(file);
    link.expect_confirmed(0);
}

fn check_all(replica: &mut Connection, steps: &[(&str, &str)]) {
    for (line, reply) in steps {
        let reply: String = reply.split(' ').map(|line| format!("{line}\r\n")).collect();
        run(replica, line, reply.as_bytes());
    }
}

fn write_groups() -> Vec<Vec<u8>> {
    let far = (FAR as i64).to_le_bytes();
    let none = (-1_i64).to_le_bytes();
    let whole_set = b"\x0e\x02\0\0\0\x03\0\0\0\x01\0\x02\0\x03\0";
    let pair = b"\x0c\x0c\0\0\0\x02\0\x81a\x02\x07\x01\xff";
    let stream = &WITH_GROUPS[1..WITH_GROUPS.len() - END_LENGTH];
    vec![
        entry(1, "list", b"\x02\x01a\xc0\xfe"),
        entry(2, "set", b"\x01\x01a"),
        entry(4, "hash", b"\x01\x01a\x01b"),
        entry(
            5,
            "sorted",
            &[b"\x01\x01a", &1.5_f64.to_le_bytes()[..]].concat(),
        ),
        entry(11, "numbers", whole_set),
        entry(16, "small hash", pair),
        entry(17, "small sorted", pair),
        entry(
            18,
            "small list",
            &[b"\x02\x02", &pair[..], b"\x01\x01b"].concat(),
        ),
        entry(20, "small set", pair),
        entry(21, "stream", stream),
        entry(
            22,
            "fields",
            &[b"\x02\x01a\x01b", &far[..], b"\x01c\x01d", &none].concat(),
        ),
    ]
}

fn check_groups(replica: &mut Connection) {
    check_all(
        replica,
        &[
            ("LRANGE list 0 -1", "*2 $1 a $2 -2"),
            ("SMEMBERS set", "*1 $1 a"),
            ("HGETALL hash", "*2 $1 a $1 b"),
            ("ZRANGE sorted 0 -1 WITHSCORES", "*2 $1 a $3 1.5"),
            ("SCARD numbers", ":3"),
            ("SISMEMBER numbers 3", ":1"),
            ("XLEN stream", ":3"),
            ("XRANGE stream 3-1 +", "*1 *2 $3 3-1 *2 $1 f $1 y"),
            ("XPENDING stream g", "*4 :1 $3 2-2 $3 2-2 *1 *2 $1 c $1 1"),
            ("HPEXPIRETIME fields FIELDS 2 a c", "*2 :4000000000000 :-1"),
            ("HMGET fields a c", "*2 $1 b $1 d"),
        ],
    );
    for (words, reply) in [
        ([&b"HGET"[..], b"small hash", b"a"], &b"$1\r\n7\r\n"[..]),
        ([b"ZSCORE", b"small sorted", b"a"], b"$1\r\n7\r\n"),
        ([b"LINDEX", b"small list", b"2"], b"$1\r\nb\r\n"),
        ([b"SISMEMBER", b"small set", b"7"], b":1\r\n"),
    ] {
        replica.send(&request(&words));
        replica.expect_reply(reply);
    }
}

fn expect_refused(content: &[u8], reason: &str) {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    set(&mut replica, b"text", b"old");
    let primary = Primary::start(&mut replica);
    let mut link = primary.accept_copy();
    link.write(content);
    link.expect_dropped();
    get(&mut replica, b"text", &bulk(b"old"));
    let log = read_log(&mut replica);
    let line = format!("could not take the copy of the primary: {reason}\n");
    assert!(log.contains(&line), "{reason} is not in {log}");
}

fn expect_bad_file(file: &[u8], reason: &str) {
    let head = format!("${}\r\n", file.len());
    expect_refused(&[head.as_bytes(), file].concat(), reason);
}

#[test]
fn each_type_of_value_arrives() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    copy(&mut replica, &file(&write_groups()));
    check_groups(&mut replica);
}

#[test]
fn a_counted_file_that_comes_byte_by_byte_arrives() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let packed = entry(0, "packed", b"\xc3\x04\x05\x00a\x40\x00");
    let file = file(&[write_groups(), vec![packed]].concat());
    let primary = Primary::start(&mut replica);
    let mut link = primary.accept_copy();
    link.write_slowly(format!("${}\r\n", file.len()).as_bytes());
    link.write_slowly(&file);
    link.expect_confirmed(0);
    check_groups(&mut replica);
    get(&mut replica, b"packed", &bulk(b"aaaaa"));
}

#[test]
fn a_marked_file_with_starts_of_the_mark_arrives() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let values: [&[u8]; 4] = [b"aaab", b"aabaabaaX", b"b", &[b"a", &MARK[..39]].concat()];
    let entries = ["one", "two", "three", "four"].into_iter().zip(values);
    let entries: Vec<_> = entries
        .map(|(key, value)| entry(0, key, &text(value)))
        .collect();
    let primary = Primary::start(&mut replica);
    let mut link = primary.accept_copy();
    link.write(&[b"$EOF:", MARK, b"\r\n"].concat());
    link.write_slowly(&[&*file(&entries), MARK].concat());
    link.expect_confirmed(0);
    for (key, value) in ["one", "two", "three", "four"].into_iter().zip(values) {
        get(&mut replica, key.as_bytes(), &bulk(value));
    }
}

#[test]
fn each_form_of_text_and_length_arrives() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let letters = [b'a'; 300];
    let values: [(&str, &[u8], &[u8]); 8] = [
        ("byte", b"\xc0\xff", b"-1"),
        ("two bytes", b"\xc1\x00\x80", b"-32768"),
        ("four bytes", b"\xc2\xff\xff\xff\x7f", b"2147483647"),
        ("short", b"\x01a", b"a"),
        ("middle", &[b"\x41\x2c", &letters[..]].concat(), &letters),
        (
            "long",
            &[b"\x80\0\0\x01\x2c", &letters[..]].concat(),
            &letters,
        ),
        ("longest", b"\x81\0\0\0\0\0\0\0\x01b", b"b"),
        ("packed", b"\xc3\x04\x05\x00a\x40\x00", b"aaaaa"),
    ];
    let entries = values.map(|(key, written, _)| entry(0, key, written));
    copy(&mut replica, &file(&entries));
    for (key, _, value) in values {
        get(&mut replica, key.as_bytes(), &bulk(value));
    }
}

#[test]
fn a_large_text_and_the_texts_after_it_arrive() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let large = vec![b'x'; LARGE];
    let length = (LARGE as u32).to_be_bytes();
    let first = entry(0, "large", &[b"\x80", &length[..], &large].concat());
    let second = entry(0, "small", b"\x01a");
    let file = file(&[first, second]);
    let primary = Primary::start(&mut replica);
    let mut link = primary.accept_copy();
    link.write(format!("${}\r\n", file.len()).as_bytes());
    let (start, rest) = file.split_at(file.len() - 12);
    link.write_apart([start, rest]);
    link.expect_confirmed(0);
    run(
        &mut replica,
        "STRLEN large",
        format!(":{LARGE}\r\n").as_bytes(),
    );
    get(&mut replica, b"small", &bulk(b"a"));
}

#[test]
fn expiries_and_idle_times_arrive() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let entries = [
        b"\xfb\x04\x02".to_vec(),
        [b"\xfc", &FAR.to_le_bytes()[..]].concat(),
        entry(0, "milliseconds", b"\x01a"),
        [b"\xfd", &2_000_000_000_i32.to_le_bytes()[..]].concat(),
        entry(0, "seconds", b"\x01a"),
        b"\xf8\x43\xe8".to_vec(),
        entry(0, "idle", b"\x01a"),
        entry(0, "plain", b"\x01a"),
    ];
    copy(&mut replica, &file(&entries));
    check_all(
        &mut replica,
        &[
            ("PEXPIRETIME milliseconds", ":4000000000000"),
            ("PEXPIRETIME seconds", ":2000000000000"),
            ("PEXPIRETIME plain", ":-1"),
        ],
    );
    replica.send(&request(&[b"OBJECT", b"IDLETIME", b"idle"]));
    let reply = String::from_utf8(replica.receive_exactly(7)).unwrap();
    assert!((":1000\r\n"..=":1020\r\n").contains(&&*reply), "{reply:?}");
}

#[test]
fn frequencies_arrive() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    run(&mut replica, "CONFIG SET maxmemory-policy allkeys-lfu", OK);
    let entries = [b"\xf9\xc8".to_vec(), entry(0, "often", b"\x01a")];
    copy(&mut replica, &file(&entries));
    run(&mut replica, "OBJECT FREQ often", b":200\r\n");
}

#[test]
fn functions_arrive() {
    let Some((_server, mut replica)) = start_replica() else {
        return;
    };
    let length = [0x40, LIBRARY.len() as u8];
    let library = [b"\xf5", &length[..], LIBRARY.as_bytes()].concat();
    copy(&mut replica, &file(&[library]));
    run(&mut replica, "FCALL one 0", b":1\r\n");
}

#[test]
fn a_file_of_each_known_version_arrives() {
    for start in ["VALKEY080", "VALKEY081", "REDIS0009", "REDIS0011"] {
        let Some((_server, mut replica)) = start_replica() else {
            return;
        };
        let file = file_from(start.as_bytes(), &[entry(0, "text", b"\x01a")]);
        copy(&mut replica, &file);
        get(&mut replica, b"text", &bulk(b"a"));
    }
}

#[test]
fn a_note_names_the_database_of_the_changes() {
    for (number, database) in [(&b"\xc0\x03"[..], 3), (b"\x0215", 15), (b"\x0216", 0)] {
        let Some((_server, mut replica)) = start_replica() else {
            return;
        };
        let notes = [
            entry(0xfa, "valkey-ver", b"\x059.2.2"),
            entry(0xfa, "repl-stream-db", number),
        ];
        let primary = Primary::start(&mut replica);
        let mut link = primary.accept_copy();
        link.write_counted(&file(&notes));
        let change = request(&[b"SET", b"text", b"new"]);
        link.write(&change);
        link.write(&request(&[b"REPLCONF", b"GETACK", b"*"]));
        link.expect_confirmed(100 + change.len());
        run(&mut replica, &format!("SELECT {database}"), OK);
        get(&mut replica, b"text", &bulk(b"new"));
    }
}

#[test]
fn heads_that_are_wrong_are_refused() {
    for head in ["100\r\n", "$-1\r\n", "$EOF:short\r\n"] {
        expect_refused(head.as_bytes(), "wrong head of the file");
    }
}

#[test]
fn files_without_a_known_start_are_refused() {
    for start in ["VALKEY079", "REDIS0012", "VALKEYabc", "OTHER0080"] {
        let file = file_from(start.as_bytes(), &[]);
        expect_bad_file(&file, "the file has an unknown start");
    }
}

#[test]
fn files_with_an_early_end_are_refused() {
    let whole = file(&[entry(0, "text", b"\x01a")]);
    let cut = &whole[..whole.len() - 1];
    expect_bad_file(cut, "the file ends too early");
    let marked = [b"$EOF:", MARK, b"\r\n", cut, MARK].concat();
    expect_refused(&marked, "the file ends too early");
}

#[test]
fn a_wrong_checksum_is_refused() {
    let file = [
        b"VALKEY080",
        &*entry(0, "text", b"\x01a"),
        b"\xff\x01\0\0\0\0\0\0\0",
    ];
    expect_bad_file(&file.concat(), "the checksum of the file is wrong");
}

#[test]
fn lengths_that_are_wrong_are_refused() {
    let long = entry(0, "text", b"\x81\xff\xff\xff\xff\xff\xff\xff\xff");
    let reason = "a text of 18446744073709551615 bytes in the file is too long";
    expect_bad_file(&file(&[long]), reason);
    let bad = entry(0, "text", b"\x82");
    expect_bad_file(&file(&[bad]), "bad length mark 130 in the file");
}

#[test]
fn types_and_values_that_are_wrong_are_refused() {
    let unknown = entry(7, "text", b"\x01a");
    expect_bad_file(&file(&[unknown]), "unknown mark or type 7 in the file");
    let bad = entry(11, "set", b"\x01a");
    let reason = "bad content after mark or type 11 in the file";
    expect_bad_file(&file(&[bad]), reason);
}

#[test]
fn a_database_that_is_too_high_is_refused() {
    let content = [b"\xfe\x10".to_vec(), entry(0, "text", b"\x01a")];
    expect_bad_file(&file(&content), "it has database 16, here are only 16");
}

#[test]
fn functions_that_do_not_load_are_refused() {
    let library = [b"\xf5", &*text(b"#!lua name=empty\nlocal one = 1")].concat();
    expect_bad_file(&file(&[library]), "No functions registered");
}
