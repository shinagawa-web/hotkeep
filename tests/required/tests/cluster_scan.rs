use std::collections::BTreeSet;
use std::sync::LazyLock;
use support::{Connection, OK, OwnServer, bulk, request, run, start_cluster, start_server};

const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NO_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const BAD_SLOT: &[u8] = b"-ERR Invalid or out of range slot\r\n";
const BAD_CURSOR: &[u8] = b"-ERR Invalid cursor\r\n";
const MOST_STEPS: usize = 5000;

static CLUSTER: LazyLock<Vec<OwnServer>> = LazyLock::new(|| {
    let servers = start_cluster(3);
    let mut scan = Scan::over(&servers);
    for number in 0..300 {
        scan.write(&format!("SET data:{number} {number}"));
        scan.write(&format!("SET {{together}}:{number} {number}"));
    }
    for number in 0..20 {
        scan.write(&format!("SADD data:set:{number} a"));
        scan.write(&format!("HSET data:hash:{number} a 1"));
    }
    servers
});

struct Scan {
    ports: Vec<u16>,
    connections: Vec<Connection>,
}

struct Found {
    keys: Vec<String>,
    steps: usize,
}

fn words(line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    request(&words)
}

fn receive(connection: &mut Connection) -> Vec<u8> {
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let size = str::from_utf8(&reply[1..reply.len() - 2])
        .unwrap()
        .parse::<usize>();
    match (reply[0], size) {
        (b'$', Ok(size)) => reply.extend(connection.receive_exactly(size + 2)),
        (b'*', Ok(size)) => {
            for _ in 0..size {
                reply.extend(receive(connection));
            }
        }
        _ => {}
    }
    reply
}

fn answer(connection: &mut Connection, line: &str) -> Vec<u8> {
    connection.send(&words(line));
    receive(connection)
}

fn texts(reply: &[u8]) -> Vec<String> {
    let reply = String::from_utf8(reply.to_vec()).unwrap();
    let mut lines = reply.lines();
    let mut texts = Vec::new();
    while let Some(line) = lines.next() {
        if line.starts_with('$') {
            texts.push(lines.next().unwrap().to_string());
        }
    }
    texts
}

impl Scan {
    fn over(servers: &[OwnServer]) -> Self {
        Scan {
            ports: servers.iter().map(OwnServer::port).collect(),
            connections: servers.iter().map(|server| server.connect("")).collect(),
        }
    }

    fn ask(&mut self, line: &str) -> Vec<u8> {
        let reply = answer(&mut self.connections[0], line);
        let Some(moved) = reply.strip_prefix(b"-MOVED ") else {
            return reply;
        };
        let moved = str::from_utf8(moved).unwrap().trim_end();
        let port: u16 = moved.rsplit(':').next().unwrap().parse().unwrap();
        let number = self.ports.iter().position(|known| *known == port).unwrap();
        let reply = answer(&mut self.connections[number], line);
        assert!(!reply.starts_with(b"-MOVED"), "{line}: moved twice");
        reply
    }

    fn write(&mut self, line: &str) {
        let reply = self.ask(line);
        assert_ne!(reply[0], b'-', "{line}: {}", reply.escape_ascii());
    }

    fn all(&mut self, options: &str) -> Found {
        let mut cursor = "0".to_string();
        let mut found = Found {
            keys: Vec::new(),
            steps: 0,
        };
        loop {
            let line = format!("CLUSTERSCAN {cursor}{options}");
            let reply = self.ask(&line);
            assert!(reply.starts_with(b"*2\r\n$"), "{}", reply.escape_ascii());
            let mut texts = texts(&reply).into_iter();
            cursor = texts.next().unwrap();
            found.keys.extend(texts);
            found.steps += 1;
            if cursor == "0" {
                return found;
            }
            assert!(found.steps < MOST_STEPS, "the cursor never ends");
        }
    }
}

fn cluster() -> Scan {
    Scan::over(&CLUSTER)
}

fn expect_once(found: &[String], expected: impl IntoIterator<Item = String>) {
    let names: BTreeSet<_> = found.iter().cloned().collect();
    assert_eq!(names.len(), found.len(), "a key was found twice");
    assert_eq!(names, expected.into_iter().collect());
}

fn names(start: &str, count: usize) -> impl Iterator<Item = String> {
    (0..count).map(move |number| format!("{start}{number}"))
}

fn all_names() -> impl Iterator<Item = String> {
    names("data:", 300)
        .chain(names("{together}:", 300))
        .chain(names("data:set:", 20))
        .chain(names("data:hash:", 20))
}

fn slot_of(scan: &mut Scan, key: &str) -> usize {
    let reply = scan.ask(&format!("CLUSTER KEYSLOT {key}"));
    let digits = str::from_utf8(&reply[1..]).unwrap().trim_end();
    digits.parse().unwrap()
}

fn expect_from_owner(line: &str, expected: &[u8]) {
    let reply = cluster().ask(line);
    assert_eq!(
        reply.escape_ascii().to_string(),
        expected.escape_ascii().to_string(),
        "{line}"
    );
}

fn payload(connection: &mut Connection, key: &str) -> Vec<u8> {
    let reply = answer(connection, &format!("DUMP {key}"));
    let start = reply.iter().position(|byte| *byte == b'\n').unwrap() + 1;
    reply[start..reply.len() - 2].to_vec()
}

fn restore(connection: &mut Connection, words: &[&[u8]], reply: &[u8]) {
    connection.send(&request(&[&[b"RESTORE-ASKING".as_slice()], words].concat()));
    connection.expect_reply(reply);
}

#[test]
fn every_key_of_the_cluster_is_found_once() {
    let mut scan = cluster();
    for options in ["", " COUNT 1000"] {
        let mut found = scan.all(options).keys;
        found.retain(|key| !key.starts_with("other:"));
        expect_once(&found, all_names());
    }
}

#[test]
fn a_larger_count_takes_fewer_steps() {
    let mut scan = cluster();
    let few = scan.all(" COUNT 5 MATCH data:*");
    let many = scan.all(" COUNT 1000 MATCH data:*");
    assert!(many.steps < few.steps, "{} {}", many.steps, few.steps);
    let expected = || all_names().filter(|name| name.starts_with("data:"));
    expect_once(&few.keys, expected());
    expect_once(&many.keys, expected());
}

#[test]
fn match_leaves_out_other_keys() {
    let mut scan = cluster();
    let found = scan.all(" MATCH data:1? COUNT 100").keys;
    expect_once(&found, (10..20).map(|number| format!("data:{number}")));
    let found = scan.all(" MATCH {together}:* COUNT 100").keys;
    expect_once(&found, names("{together}:", 300));
    assert!(scan.all(" MATCH nothing* COUNT 100").keys.is_empty());
}

#[test]
fn type_leaves_out_other_types() {
    let mut scan = cluster();
    let found = scan.all(" TYPE set COUNT 100").keys;
    expect_once(&found, names("data:set:", 20));
    let found = scan.all(" COUNT 100 MATCH *:1? TYPE HASH").keys;
    expect_once(&found, (10..20).map(|number| format!("data:hash:{number}")));
    assert!(scan.all(" TYPE list COUNT 100").keys.is_empty());
}

#[test]
fn slot_finds_the_keys_of_one_slot() {
    let mut scan = cluster();
    let slot = slot_of(&mut scan, "{together}");
    let found = scan.all(&format!(" SLOT {slot}"));
    expect_once(&found.keys, names("{together}:", 300));
    assert!(found.steps > 2);
    let found = scan.all(&format!(" SLOT {slot} MATCH *:7 COUNT 1000"));
    expect_once(&found.keys, ["{together}:7".to_string()]);
    let empty = slot_of(&mut scan, "nothing-has-this-slot");
    assert!(scan.all(&format!(" SLOT {empty}")).keys.is_empty());
}

#[test]
fn a_cursor_belongs_to_the_server_of_its_slot() {
    let mut scan = cluster();
    let slot = slot_of(&mut scan, "0");
    let port = scan.ports[2];
    let moved = format!("-MOVED {slot} 127.0.0.1:{port}\r\n");
    for number in [0, 1] {
        let connection = &mut scan.connections[number];
        run(connection, "CLUSTERSCAN 0", moved.as_bytes());
        run(connection, "CLUSTERSCAN 0 COUNT x", moved.as_bytes());
    }
    let next = &texts(&answer(&mut scan.connections[2], "CLUSTERSCAN 0"))[0];
    assert_eq!(slot_of(&mut scan, next), 0);
    let line = format!("CLUSTERSCAN {next}");
    let moved = format!("-MOVED 0 127.0.0.1:{}\r\n", scan.ports[0]);
    run(&mut scan.connections[2], &line, moved.as_bytes());
    assert!(answer(&mut scan.connections[0], &line).starts_with(b"*2\r\n"));
    let mismatch = b"-ERR Cursor slot mismatch with SLOT argument\r\n";
    run(
        &mut scan.connections[0],
        &format!("{line} SLOT 9"),
        mismatch,
    );
}

#[test]
fn clusterscan_errors() {
    let wrong = b"-ERR wrong number of arguments for 'clusterscan' command\r\n";
    expect_from_owner("CLUSTERSCAN", wrong);
    expect_from_owner("CLUSTERSCAN x", BAD_CURSOR);
    expect_from_owner("CLUSTERSCAN 1", BAD_CURSOR);
    for slot in ["16384", "-1", "x"] {
        expect_from_owner(&format!("CLUSTERSCAN 0 SLOT {slot}"), BAD_SLOT);
    }
    for options in ["COUNT 0", "COUNT -1", "COUNT", "MATCH", "SLOT", "x"] {
        expect_from_owner(&format!("CLUSTERSCAN 0 {options}"), SYNTAX);
    }
    expect_from_owner("CLUSTERSCAN 0 COUNT x", NO_NUMBER);
    let unknown = b"-ERR unknown type name 'nope'\r\n";
    expect_from_owner("CLUSTERSCAN 0 TYPE nope", unknown);
    let twice = b"-ERR SLOT option can only be specified once\r\n";
    expect_from_owner("CLUSTERSCAN 0 SLOT 3 SLOT 3", twice);
}

#[test]
fn clusterscan_without_a_cluster() {
    let server = start_server();
    let disabled = b"-ERR This instance has cluster support disabled\r\n";
    run(&mut server.connect(""), "CLUSTERSCAN 0", disabled);
}

#[test]
fn restore_asking_writes_to_an_imported_slot() {
    let key = "other:moving";
    let mut scan = cluster();
    scan.write(&format!("SET {key} value"));
    let slot = slot_of(&mut scan, key);
    let from = slot * 3 / 16_384;
    let to = (from + 1) % 3;
    let ids = [from, to].map(|number| {
        let reply = answer(&mut scan.connections[number], "CLUSTER MYID");
        texts(&reply).remove(0)
    });
    let value = payload(&mut scan.connections[from], key);
    let words: [&[u8]; 3] = [key.as_bytes(), b"0", &value];
    let moved = format!("-MOVED {slot} 127.0.0.1:{}\r\n", scan.ports[from]);
    let target = &mut scan.connections[to];
    restore(target, &words, moved.as_bytes());
    let importing = format!("CLUSTER SETSLOT {slot} IMPORTING {}", ids[0]);
    run(target, &importing, OK);
    let plain = request(&[b"RESTORE", key.as_bytes(), b"0", &value]);
    target.send(&plain);
    target.expect_reply(moved.as_bytes());
    restore(target, &words, OK);
    let busy = b"-BUSYKEY Target key name already exists.\r\n";
    restore(target, &words, busy);
    run(target, &format!("GET {key}"), moved.as_bytes());
    run(target, "ASKING", OK);
    run(target, &format!("GET {key}"), &bulk(b"value"));
    run(target, "ASKING", OK);
    run(target, &format!("DEL {key}"), b":1\r\n");
    run(target, &format!("CLUSTER SETSLOT {slot} STABLE"), OK);
}

#[test]
fn restore_asking_without_a_cluster() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "SET a value", OK);
    let value = payload(&mut connection, "a");
    let connection = &mut connection;
    restore(connection, &[b"b", b"0", &value], OK);
    run(connection, "GET b", &bulk(b"value"));
    run(connection, "TTL b", b":-1\r\n");
    let time: &[u8] = b"99999999999999";
    restore(connection, &[b"b", time, &value, b"REPLACE", b"ABSTTL"], OK);
    run(connection, "PEXPIRETIME b", b":99999999999999\r\n");
    let bad = b"-ERR DUMP payload version or checksum are wrong\r\n";
    restore(connection, &[b"c", b"0", b"x"], bad);
    let negative = b"-ERR Invalid TTL value, must be >= 0\r\n";
    restore(connection, &[b"c", b"-1", &value], negative);
    restore(connection, &[b"c", b"0", &value, b"x"], SYNTAX);
    let wrong = b"-ERR wrong number of arguments for 'restore-asking' command\r\n";
    restore(connection, &[b"c", b"0"], wrong);
}
