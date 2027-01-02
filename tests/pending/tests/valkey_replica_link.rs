use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const UNKNOWN: &[u8] = b"-ERR unknown command 'HOTKEEP.FOLLOW', with args beginning with: \r\n";
const LIBRARY: &[u8] = b"#!lua name=lib\n\
    redis.register_function{function_name='f', flags={'no-writes'}, \
    callback=function() return 7 end}";

#[derive(Default)]
struct Seen {
    streams: Mutex<Vec<TcpStream>>,
    copies: AtomicUsize,
    links: AtomicUsize,
}

struct Pair {
    primary: OwnServer,
    follower: OwnServer,
    seen: Arc<Seen>,
}

fn pass(from: &mut BufReader<TcpStream>, mut to: TcpStream) {
    let _ = io::copy(from, &mut to);
    let _ = to.shutdown(Shutdown::Both);
}

fn refuse_follow(client: &mut BufReader<TcpStream>) -> io::Result<()> {
    let mut line = String::new();
    client.read_line(&mut line)?;
    let count: usize = line[1..].trim_end().parse().unwrap();
    for _ in 0..count {
        line.clear();
        client.read_line(&mut line)?;
        let mut word = vec![0; line[1..].trim_end().parse::<usize>().unwrap() + 2];
        client.read_exact(&mut word)?;
    }
    client.get_mut().write_all(UNKNOWN)
}

fn serve(client: TcpStream, port: u16, seen: &Seen) -> io::Result<()> {
    let server = TcpStream::connect(("127.0.0.1", port))?;
    let mut streams = vec![client.try_clone()?, server.try_clone()?];
    seen.streams.lock().unwrap().append(&mut streams);
    let mut client = BufReader::new(client);
    refuse_follow(&mut client)?;
    let (mut from_server, to_client) = (BufReader::new(server.try_clone()?), client.get_ref());
    let mut to_client = to_client.try_clone()?;
    spawn(move || pass(&mut client, server));
    loop {
        let mut line = Vec::new();
        from_server.read_until(b'\n', &mut line)?;
        to_client.write_all(&line)?;
        if line.starts_with(b"+FULLRESYNC ") {
            seen.copies.fetch_add(1, Relaxed);
        }
        if line.is_empty() || line.starts_with(b"+FULLRESYNC ") || line.starts_with(b"+CONTINUE") {
            seen.links.fetch_add(1, Relaxed);
            pass(&mut from_server, to_client);
            return Ok(());
        }
    }
}

impl Seen {
    fn cut(&self) {
        for stream in self.streams.lock().unwrap().drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

impl Pair {
    fn start(lines: &[&str]) -> Option<Pair> {
        let primary = start_server();
        let server = ask(&mut primary.connect("primary: "), "INFO server");
        if String::from_utf8_lossy(&server).contains("server_name:valkey") {
            return None;
        }
        run_all(&mut primary.connect("primary: "), lines);
        let pair = Pair {
            follower: start_server(),
            seen: Arc::new(Seen::default()),
            primary,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen, to) = (pair.seen.clone(), pair.primary.port());
        spawn(move || {
            for client in listener.incoming().flatten() {
                let seen = seen.clone();
                spawn(move || serve(client, to, &seen));
            }
        });
        let mut follower = pair.follower.connect("follower: ");
        run(&mut follower, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
        Some(pair)
    }

    fn connect(&self) -> [Connection; 2] {
        let primary = self.primary.connect("primary: ");
        [primary, self.follower.connect("follower: ")]
    }

    // The first mark can come in the file, before changes that are still to come.
    fn catch_up(&self, mark: &str) {
        let [mut primary, mut follower] = self.connect();
        for mark in [format!("{mark}:first"), mark.into()] {
            run_all(&mut primary, &[&format!("SET mark {mark}")]);
            let expected = bulk(mark.as_bytes());
            wait_until(|| ask(&mut follower, "GET mark") == expected);
        }
    }

    fn expect_same(&self, questions: &[&str]) {
        let [mut primary, mut follower] = self.connect();
        for question in questions {
            let expected = ask(&mut primary, question);
            let given = ask(&mut follower, question);
            let (expected, given) = (expected.escape_ascii(), given.escape_ascii());
            assert_eq!(given.to_string(), expected.to_string(), "{question}");
        }
    }
}

fn wait_until(mut is_done: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !is_done() {
        assert!(Instant::now() < deadline, "it does not happen");
        sleep(PAUSE);
    }
}

fn ask(connection: &mut Connection, line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    ask_words(connection, &words)
}

fn ask_words(connection: &mut Connection, words: &[&[u8]]) -> Vec<u8> {
    const END: &[u8] = b"$9\r\n<the end>\r\n";
    connection.send(&[request(words), request(&[b"ECHO", b"<the end>"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(END) {
        reply.extend(connection.receive_exactly(1));
    }
    reply.truncate(reply.len() - END.len());
    reply
}

fn run_all(connection: &mut Connection, lines: &[&str]) {
    for line in lines {
        let reply = ask(connection, line);
        assert!(!reply.starts_with(b"-"), "{line}: {}", reply.escape_ascii());
    }
}

const TYPES: [&str; 15] = [
    "SET text some",
    "SET number 12345",
    "SET late v PXAT 99999999999999",
    "RPUSH list a 1 b -70000",
    "SADD numbers 1 2 3",
    "SADD names a b c",
    "HSET hash f v g 5",
    "HPEXPIREAT hash 99999999999999 FIELDS 1 f",
    "ZADD sorted 1.5 a -2 b inf c",
    "XADD stream 1-1 f v g 300",
    "XADD stream 2-5 f -70000 g 5000000000",
    "XADD stream 70000-1 other -3000",
    "XADD stream 9000000-0 f 9000000 g 40000",
    "XADD stream 9000000-9000 f 30000 g -30000",
    "SETBIT bits 9 1",
];
const QUESTIONS: [&str; 16] = [
    "DBSIZE",
    "GET text",
    "GET number",
    "GET late",
    "PEXPIRETIME late",
    "LRANGE list 0 -1",
    "SORT_RO numbers",
    "SORT_RO names ALPHA",
    "HGET hash f",
    "HGET hash g",
    "HPEXPIRETIME hash FIELDS 2 f g",
    "ZRANGE sorted 0 -1 WITHSCORES",
    "XRANGE stream - +",
    "GET bits",
    "XINFO STREAM stream",
    "TYPE stream",
];

#[test]
fn each_type_in_the_file() {
    let Some(pair) = Pair::start(&TYPES) else {
        return;
    };
    pair.catch_up("1");
    pair.expect_same(&QUESTIONS);
    assert_eq!(pair.seen.copies.load(Relaxed), 1);
}

#[test]
fn each_type_in_the_stream() {
    let Some(pair) = Pair::start(&[]) else {
        return;
    };
    pair.catch_up("1");
    run_all(&mut pair.connect()[0], &TYPES);
    pair.catch_up("2");
    pair.expect_same(&QUESTIONS);
    let more = [
        "LPOP list",
        "SREM names a",
        "HDEL hash g",
        "ZINCRBY sorted 2 a",
        "XDEL stream 2-5",
        "XTRIM stream MAXLEN 2",
        "PERSIST late",
        "APPEND text more",
        "COPY list list2",
        "RENAME numbers numbers2",
        "SUNIONSTORE numbers numbers2 names",
    ];
    run_all(&mut pair.connect()[0], &more);
    pair.catch_up("3");
    pair.expect_same(&QUESTIONS);
    pair.expect_same(&["LRANGE list2 0 -1", "SORT_RO numbers2"]);
    assert_eq!(pair.seen.copies.load(Relaxed), 1);
}

#[test]
fn long_parts_of_a_stream() {
    let Some(pair) = Pair::start(&[]) else {
        return;
    };
    let [mut primary, _] = pair.connect();
    for (number, length) in [63, 64, 124, 125, 4_095, 4_096, 20_000].iter().enumerate() {
        let text = vec![b'x'; *length];
        let id = format!("{}-1", number + 1);
        ask_words(
            &mut primary,
            &[b"XADD", b"stream", id.as_bytes(), b"f", &text],
        );
    }
    pair.catch_up("1");
    pair.expect_same(&["XRANGE stream - +"]);
    pair.seen.cut();
    run_all(&mut primary, &["XADD stream 100-1 f v"]);
    pair.catch_up("2");
    pair.expect_same(&["XRANGE stream - +"]);
}

#[test]
fn groups_of_streams() {
    let start = [
        "XADD s 1-1 f v",
        "XADD s 2-1 f w",
        "XADD s 3-1 f x",
        "XGROUP CREATE s g 0",
        "XGROUP CREATE s h 2-1",
        "XGROUP CREATECONSUMER s g idle",
        "XREADGROUP GROUP g a COUNT 2 STREAMS s >",
        "XREADGROUP GROUP h b STREAMS s >",
    ];
    let questions = [
        "XINFO GROUPS s",
        "XPENDING s g",
        "XPENDING s h",
        "XRANGE s - +",
    ];
    let Some(pair) = Pair::start(&start) else {
        return;
    };
    pair.catch_up("1");
    pair.expect_same(&questions);
    let more = [
        "XREADGROUP GROUP g b STREAMS s >",
        "XACK s g 1-1",
        "XCLAIM s g c 0 2-1 TIME 5 RETRYCOUNT 9",
        "XAUTOCLAIM s h c 0 0",
        "XDEL s 3-1",
        "XAUTOCLAIM s g d 0 0",
        "XGROUP DELCONSUMER s g idle",
    ];
    run_all(&mut pair.connect()[0], &more);
    pair.catch_up("2");
    pair.expect_same(&questions);
}

#[test]
fn functions_in_the_file_and_in_the_stream() {
    let Some(pair) = Pair::start(&[]) else {
        return;
    };
    let [mut primary, mut follower] = pair.connect();
    ask_words(&mut primary, &[b"FUNCTION", b"LOAD", LIBRARY]);
    pair.catch_up("1");
    pair.expect_same(&["FUNCTION LIST WITHCODE"]);
    assert_eq!(ask(&mut follower, "FCALL_RO f 0"), b":7\r\n");
    run_all(&mut primary, &["FUNCTION DELETE lib"]);
    pair.catch_up("2");
    pair.expect_same(&["FUNCTION LIST WITHCODE"]);
}

#[test]
fn hyperloglogs() {
    let Some(pair) = Pair::start(&["PFADD a 1 2 3"]) else {
        return;
    };
    pair.catch_up("1");
    pair.expect_same(&["PFCOUNT a"]);
    let lines = ["PFADD b 3 4", "PFCOUNT b", "PFMERGE c a b", "PFADD a 9"];
    run_all(&mut pair.connect()[0], &lines);
    pair.catch_up("2");
    pair.expect_same(&["PFCOUNT a", "PFCOUNT b", "PFCOUNT c"]);
}

fn add_many(connection: &mut Connection, key: &str, count: usize) {
    let names: Vec<_> = (0..count).map(|number| format!("e{number}")).collect();
    run_all(connection, &[&format!("PFADD {key} {}", names.join(" "))]);
}

#[test]
fn hyperloglogs_of_each_size() {
    let Some(pair) = Pair::start(&["SET mark 0"]) else {
        return;
    };
    let [mut primary, _] = pair.connect();
    let sizes = [1, 900, 1_100, 20_000];
    for size in sizes {
        add_many(&mut primary, &format!("k{size}"), size);
    }
    let counts = sizes.map(|size| format!("PFCOUNT k{size}"));
    let counts = counts.each_ref().map(|line| &**line);
    pair.catch_up("1");
    pair.expect_same(&counts);
    add_many(&mut primary, "k900", 30_000);
    run_all(
        &mut primary,
        &["PFMERGE k1 k1100", "PEXPIREAT k1 99999999999999"],
    );
    run_all(&mut primary, &["PFADD k1 x y z", "PFADD empty"]);
    pair.catch_up("2");
    pair.expect_same(&counts);
    pair.expect_same(&["PFCOUNT empty", "PEXPIRETIME k1"]);
    let again = Pair {
        follower: start_server(),
        seen: pair.seen.clone(),
        primary: pair.primary,
    };
    let port = again.primary.port();
    let mut follower = again.follower.connect("follower: ");
    run(&mut follower, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
    again.catch_up("3");
    again.expect_same(&counts);
    again.expect_same(&["PFCOUNT empty", "PEXPIRETIME k1"]);
}

#[test]
fn a_hyperloglog_that_is_changed_as_a_text() {
    let Some(pair) = Pair::start(&["PFADD a 1 2 3", "PFADD b 1 2 3"]) else {
        return;
    };
    pair.catch_up("1");
    let lines = ["APPEND a x", "EXPIREAT b 99999999999"];
    run_all(&mut pair.connect()[0], &lines);
    pair.catch_up("2");
    pair.expect_same(&["PFCOUNT b", "EXPIRETIME b"]);
}

#[test]
fn a_cut_link_goes_on_without_a_copy() {
    let Some(pair) = Pair::start(&["SET a 1"]) else {
        return;
    };
    pair.catch_up("1");
    let [mut primary, _] = pair.connect();
    for number in 2..5 {
        pair.seen.cut();
        run_all(
            &mut primary,
            &["SELECT 1", "INCR n", "SELECT 0", "RPUSH l a"],
        );
        pair.catch_up(&number.to_string());
        pair.expect_same(&["GET a", "LRANGE l 0 -1", "DBSIZE", "INFO keyspace"]);
    }
    assert_eq!(pair.seen.copies.load(Relaxed), 1);
    assert!(pair.seen.links.load(Relaxed) >= 4);
}

#[test]
fn changes_during_the_copy_are_neither_lost_nor_doubled() {
    let Some(pair) = Pair::start(&[]) else {
        return;
    };
    pair.catch_up("1");
    let [mut primary, _] = pair.connect();
    let text = vec![b'x'; 200_000];
    for number in 0..100 {
        let key = format!("large:{number}");
        ask_words(&mut primary, &[b"SET", key.as_bytes(), &text]);
    }
    let target = ask(&mut pair.connect()[1], "ROLE");
    let port = String::from_utf8_lossy(&target).lines().nth(5).unwrap()[1..].to_string();
    let [_, mut follower] = pair.connect();
    run(&mut follower, "REPLICAOF NO ONE", OK);
    run_all(&mut follower, &["SET own 1"]);
    run(&mut follower, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
    for number in 0..400 {
        let key = number % 50;
        let lines = [
            format!("INCR counter:{key}"),
            format!("RPUSH list:{key} {number}"),
            format!("MSET a:{key} {number} b:{key} {number}"),
            format!("ZINCRBY sorted:{key} 1 m"),
        ];
        run_all(&mut primary, &lines.each_ref().map(|line| &**line));
    }
    let lines = ["MULTI", "INCR counter:1", "LPOP list:1", "EXEC"];
    let parts = lines.map(|line| request(&line.split(' ').map(str::as_bytes).collect::<Vec<_>>()));
    primary.send(&parts.concat());
    let replies = "+OK\r\n+QUEUED\r\n+QUEUED\r\n*2\r\n:9\r\n$1\r\n1\r\n";
    primary.expect_reply(replies.as_bytes());
    pair.catch_up("2");
    let questions = (0..50).flat_map(|key| {
        [
            format!("GET counter:{key}"),
            format!("LRANGE list:{key} 0 -1"),
            format!("MGET a:{key} b:{key}"),
            format!("ZSCORE sorted:{key} m"),
        ]
    });
    let questions: Vec<_> = questions.chain(["DBSIZE".into()]).collect();
    pair.expect_same(&questions.iter().map(|line| &**line).collect::<Vec<_>>());
}

#[test]
fn an_own_follower_and_one_through_psync_get_the_same_changes() {
    let Some(pair) = Pair::start(&["SET a 1"]) else {
        return;
    };
    pair.catch_up("1");
    let own = start_server();
    let [mut primary, _] = pair.connect();
    let mut follower = own.connect("own follower: ");
    let port = pair.primary.port();
    run(&mut follower, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
    ask_words(&mut primary, &[b"FUNCTION", b"LOAD", LIBRARY]);
    let lines = [
        "XADD s 1-1 f v",
        "XGROUP CREATE s g 0",
        "XREADGROUP GROUP g a STREAMS s >",
        "PFADD p 1 2",
        "HSET h f v",
        "SPOP none",
    ];
    run_all(&mut primary, &lines);
    pair.catch_up("2");
    wait_until(|| ask(&mut follower, "GET mark") == bulk(b"2"));
    let questions = [
        "XPENDING s g",
        "PFCOUNT p",
        "HGET h f",
        "FUNCTION LIST WITHCODE",
    ];
    pair.expect_same(&questions);
    for question in questions {
        let expected = ask(&mut primary, question);
        assert!(ask(&mut follower, question) == expected, "{question}");
    }
    assert_eq!(pair.seen.copies.load(Relaxed), 1);
}
