use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, OwnServer, bulk, request, run, set, set_many, start_server,
};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const SLOW: Duration = Duration::from_millis(20);
const KEYS: usize = 1000;
const SIZE: usize = 20_000;
const PASSED: usize = 1_000_000;
const QUEUED: &[u8] = b"+QUEUED\r\n";
const LIBRARY: &str = "#!lua name=new\nserver.register_function{function_name='seven', \
    callback=function() return 7 end, flags={'no-writes'}}";

#[derive(Default)]
struct Gate {
    is_open: AtomicBool,
    cuts: AtomicBool,
    stopped: AtomicUsize,
}

struct Way {
    gate: Arc<Gate>,
    port: u16,
}

impl Gate {
    fn pass(&self, mut from: TcpStream, mut to: TcpStream) {
        let mut buffer = vec![0; 65536];
        let mut passed = 0;
        while let Ok(length @ 1..) = from.read(&mut buffer) {
            let was_short = passed < PASSED;
            passed += length;
            if passed >= PASSED && !self.is_open.load(SeqCst) {
                self.stopped.fetch_add(usize::from(was_short), SeqCst);
                if self.cuts.load(SeqCst) {
                    break;
                }
                sleep(SLOW);
            }
            if to.write_all(&buffer[..length]).is_err() {
                break;
            }
        }
        let _ = from.shutdown(Shutdown::Both);
        let _ = to.shutdown(Shutdown::Both);
    }

    fn wait_for_stops(&self, count: usize) {
        let deadline = Instant::now() + PATIENCE;
        while self.stopped.load(SeqCst) < count {
            assert!(Instant::now() < deadline, "the copy did not come so far");
            sleep(PAUSE);
        }
    }
}

fn start_way(primary: &OwnServer, cuts: bool) -> Way {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let gate = Arc::new(Gate::default());
    gate.cuts.store(cuts, SeqCst);
    let (target, shared) = (primary.port(), gate.clone());
    spawn(move || {
        for replica in listener.incoming() {
            let replica = replica.unwrap();
            let Ok(primary) = TcpStream::connect(("127.0.0.1", target)) else {
                continue;
            };
            let back = (replica.try_clone().unwrap(), primary.try_clone().unwrap());
            let open = Gate {
                is_open: true.into(),
                ..Gate::default()
            };
            spawn(move || open.pass(back.0, back.1));
            let gate = shared.clone();
            spawn(move || gate.pass(primary, replica));
        }
    });
    Way { gate, port }
}

fn follow(replica: &mut Connection, port: u16) {
    run(replica, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
}

fn receive(connection: &mut Connection) -> Vec<u8> {
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let size = str::from_utf8(&reply[1..reply.len() - 2]).unwrap_or_default();
    if let (b'$', Ok(size)) = (reply[0], size.parse::<usize>()) {
        reply.extend(connection.receive_exactly(size + 2));
    }
    reply
}

fn answer(connection: &mut Connection, line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    receive(connection)
}

fn wait_for(connection: &mut Connection, line: &str, expected: &[u8]) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let received = answer(connection, line);
        if received == expected {
            return;
        }
        let shown = received.escape_ascii();
        assert!(Instant::now() < deadline, "{line}: received \"{shown}\"");
        sleep(PAUSE);
    }
}

fn is_loading(reply: &[u8]) -> bool {
    reply.starts_with(b"-LOADING")
}

fn expect_unless_loading(connection: &mut Connection, line: &str, expected: &[u8]) {
    let received = answer(connection, line);
    let shown = received.escape_ascii();
    assert!(
        received == expected || is_loading(&received),
        "{line}: received \"{shown}\""
    );
}

fn is_linked(connection: &mut Connection) -> bool {
    let reply = String::from_utf8(answer(connection, "INFO replication")).unwrap();
    reply.contains("master_link_status:up")
}

fn wait_until_linked(connection: &mut Connection) {
    let deadline = Instant::now() + PATIENCE;
    while !is_linked(connection) {
        assert!(Instant::now() < deadline, "the copy did not end");
        sleep(PAUSE);
    }
}

fn mixed(number: usize) -> Vec<u8> {
    let mut state = number as u64 + 1;
    let next = |_| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 56) as u8
    };
    (0..SIZE).map(next).collect()
}

fn start_filled() -> (OwnServer, Connection) {
    let primary = start_server();
    let mut writer = primary.connect("primary: ");
    for number in 0..KEYS {
        set(&mut writer, &support::key("large", number), &mixed(number));
    }
    set(&mut writer, b"both", b"new");
    (primary, writer)
}

fn start_old() -> (OwnServer, Connection) {
    let replica = start_server();
    let mut reader = replica.connect("replica: ");
    set(&mut reader, b"old", b"value");
    set(&mut reader, b"both", b"old");
    (replica, reader)
}

fn expect_old(reader: &mut Connection) {
    for _ in 0..20 {
        expect_unless_loading(reader, "GET old", &bulk(b"value"));
        expect_unless_loading(reader, "GET both", &bulk(b"old"));
        expect_unless_loading(reader, "DBSIZE", b":2\r\n");
    }
}

#[test]
fn a_replica_shows_no_part_of_a_copy() {
    let [primary, replica] = [start_server(), start_server()];
    let mut writer = primary.connect("primary: ");
    let mut link = replica.connect("replica: ");
    let mut reader = replica.connect("reader: ");
    set_many(&mut writer, "key", 0..20_000, 10);
    set_many(&mut link, "key", 0..400, 10);
    let names: Vec<_> = (0..400).map(|number| support::key("key", number)).collect();
    let mut words: Vec<&[u8]> = vec![b"EXISTS"];
    words.extend(names.iter().map(Vec::as_slice));
    let line = request(&words);
    follow(&mut link, primary.port());
    let deadline = Instant::now() + PATIENCE;
    let mut is_done = false;
    while !is_done {
        assert!(Instant::now() < deadline, "the copy did not end");
        is_done = is_linked(&mut link);
        reader.send(&line);
        let received = receive(&mut reader);
        let shown = received.escape_ascii();
        assert!(
            received == b":400\r\n" || is_loading(&received),
            "received \"{shown}\""
        );
    }
    wait_for(&mut reader, "DBSIZE", b":20000\r\n");
}

#[test]
fn the_old_data_stays_when_the_link_breaks_during_a_copy() {
    let (primary, _writer) = start_filled();
    let (_replica, mut reader) = start_old();
    let way = start_way(&primary, true);
    follow(&mut reader, way.port);
    for count in 1..4 {
        way.gate.wait_for_stops(count);
        expect_old(&mut reader);
    }
    way.gate.is_open.store(true, SeqCst);
    wait_for(&mut reader, "GET both", &bulk(b"new"));
    wait_for(&mut reader, "GET old", MISSING);
    wait_for(
        &mut reader,
        "DBSIZE",
        format!(":{}\r\n", KEYS + 1).as_bytes(),
    );
}

#[test]
fn changes_during_a_copy_come_with_it() {
    let (primary, mut writer) = start_filled();
    let (replica, mut reader) = start_old();
    for line in ["SELECT 5", "SET far away", "SELECT 0"] {
        run(&mut reader, line, OK);
    }
    let mut watching = replica.connect("watching: ");
    run(&mut watching, "WATCH both", OK);
    let way = start_way(&primary, false);
    follow(&mut reader, way.port);
    way.gate.wait_for_stops(1);
    run(&mut writer, "SET late change", OK);
    run(&mut writer, "MULTI", OK);
    run(&mut writer, "HSET hash field one", QUEUED);
    run(&mut writer, "RPUSH list one two", QUEUED);
    run(&mut writer, "EXEC", b"*2\r\n:1\r\n:2\r\n");
    run(&mut writer, "HSET hash other two", b":1\r\n");
    let load = request(&[b"FUNCTION", b"LOAD", LIBRARY.as_bytes()]);
    writer.send(&load);
    writer.expect_reply(&bulk(b"new"));
    for line in ["SELECT 2", "SET gone yes", "FLUSHDB", "SET swapped yes"] {
        run(&mut writer, line, OK);
    }
    for line in ["SWAPDB 2 3", "SELECT 0"] {
        run(&mut writer, line, OK);
    }
    way.gate.is_open.store(true, SeqCst);
    wait_until_linked(&mut reader);
    wait_for(&mut reader, "GET late", &bulk(b"change"));
    wait_for(&mut reader, "HGET hash field", &bulk(b"one"));
    wait_for(&mut reader, "HGET hash other", &bulk(b"two"));
    wait_for(&mut reader, "LLEN list", b":2\r\n");
    wait_for(&mut reader, "FCALL_RO seven 0", b":7\r\n");
    wait_for(
        &mut reader,
        "DBSIZE",
        format!(":{}\r\n", KEYS + 4).as_bytes(),
    );
    for (line, reply) in [
        ("SELECT 5", OK),
        ("DBSIZE", b":0\r\n"),
        ("SELECT 2", OK),
        ("DBSIZE", b":0\r\n"),
        ("SELECT 3", OK),
        ("GET swapped", &bulk(b"yes")),
        ("DBSIZE", b":1\r\n"),
    ] {
        wait_for(&mut reader, line, reply);
    }
    run(&mut watching, "MULTI", OK);
    run(&mut watching, "GET both", QUEUED);
    run(&mut watching, "EXEC", b"*-1\r\n");
}

#[test]
fn all_data_removed_during_a_copy_does_not_arrive() {
    let (primary, mut writer) = start_filled();
    let (_replica, mut reader) = start_old();
    let way = start_way(&primary, false);
    follow(&mut reader, way.port);
    way.gate.wait_for_stops(1);
    run(&mut writer, "FLUSHALL", OK);
    run(&mut writer, "SET left yes", OK);
    way.gate.is_open.store(true, SeqCst);
    wait_for(&mut reader, "GET left", &bulk(b"yes"));
    wait_for(&mut reader, "DBSIZE", b":1\r\n");
}

#[test]
fn a_replica_that_leaves_during_a_copy_keeps_its_data() {
    let (primary, _writer) = start_filled();
    let (_replica, mut reader) = start_old();
    let way = start_way(&primary, false);
    follow(&mut reader, way.port);
    way.gate.wait_for_stops(1);
    let left = answer(&mut reader, "REPLICAOF NO ONE");
    if is_loading(&left) {
        return;
    }
    assert_eq!(left, OK);
    run(&mut reader, "SET own change", OK);
    run(&mut reader, "GET old", &bulk(b"value"));
    run(&mut reader, "GET both", &bulk(b"old"));
    run(&mut reader, "DBSIZE", b":3\r\n");
    way.gate.is_open.store(true, SeqCst);
    follow(&mut reader, way.port);
    wait_for(&mut reader, "GET both", &bulk(b"new"));
    wait_for(&mut reader, "GET own", MISSING);
    let last = mixed(KEYS - 1);
    let name = String::from_utf8(support::key("large", KEYS - 1)).unwrap();
    wait_for(&mut reader, &format!("GET {name}"), &bulk(&last));
}

#[test]
fn a_replica_of_a_replica_gets_the_new_copy() {
    let (primary, mut writer) = start_filled();
    let (middle, mut reader) = start_old();
    let last = start_server();
    let mut end = last.connect("last: ");
    follow(&mut end, middle.port());
    wait_for(&mut end, "GET both", &bulk(b"old"));
    follow(&mut reader, primary.port());
    wait_for(&mut end, "GET both", &bulk(b"new"));
    wait_for(&mut end, "GET old", MISSING);
    run(&mut writer, "SET later yes", OK);
    wait_for(&mut end, "GET later", &bulk(b"yes"));
    wait_for(&mut end, "DBSIZE", format!(":{}\r\n", KEYS + 2).as_bytes());
}
