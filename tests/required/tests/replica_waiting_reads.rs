use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, OwnServer, array, bulk, free_port, request, run, start_server,
    start_server_with,
};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";

struct Pair {
    primary: OwnServer,
    replica: OwnServer,
    writer: Connection,
    reader: Connection,
    watcher: Connection,
}

fn receive_line(connection: &mut Connection) -> Vec<u8> {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    line
}

fn receive(connection: &mut Connection) -> Vec<u8> {
    let line = receive_line(connection);
    let size = str::from_utf8(&line[1..line.len() - 2]).unwrap();
    match (line[0], size.parse::<usize>()) {
        (b'$', Ok(size)) => connection.receive_exactly(size + 2)[..size].into(),
        (b'*', Ok(size)) => (0..size).flat_map(|_| receive(connection)).collect(),
        _ => line,
    }
}

fn ask(connection: &mut Connection, words: &[&[u8]]) -> Vec<u8> {
    connection.send(&request(words));
    receive(connection)
}

fn ask_line(connection: &mut Connection, line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    ask(connection, &words)
}

fn wait_for(connection: &mut Connection, line: &str, part: &str) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let reply = ask_line(connection, line);
        let reply = String::from_utf8_lossy(&reply);
        if reply.contains(part) {
            return;
        }
        assert!(Instant::now() < deadline, "{line}: no {part} in {reply}");
        sleep(PAUSE);
    }
}

fn news(key: &str) -> Vec<u8> {
    let start = [&b"*1\r\n*2\r\n"[..], &bulk(key.as_bytes())].concat();
    let entry = [&b"*1\r\n*2\r\n"[..], &bulk(b"1-1"), &array(&["foo", "bar"])].concat();
    [start, entry].concat()
}

fn in_cluster() -> OwnServer {
    let port = free_port().unwrap().to_string();
    start_server_with(&["--cluster-enabled", "yes", "--cluster-port", &port], &[])
}

impl Pair {
    fn new(primary: OwnServer, replica: OwnServer) -> Pair {
        Pair {
            writer: primary.connect("primary: "),
            reader: replica.connect("reader: "),
            watcher: replica.connect("watcher: "),
            primary,
            replica,
        }
    }

    fn start() -> Pair {
        let mut pair = Pair::new(start_server(), start_server());
        let line = format!("REPLICAOF 127.0.0.1 {}", pair.primary.port());
        run(&mut pair.watcher, &line, OK);
        pair.wait_for_link();
        pair
    }

    fn start_in_cluster() -> Pair {
        let mut pair = Pair::new(in_cluster(), in_cluster());
        run(&mut pair.writer, "CLUSTER ADDSLOTSRANGE 0 16383", OK);
        let id = ask_line(&mut pair.writer, "CLUSTER MYID");
        let id = String::from_utf8(id).unwrap();
        let nodes = String::from_utf8(ask_line(&mut pair.writer, "CLUSTER NODES")).unwrap();
        let bus = nodes.split(['@', ' ', ',']).nth(2).unwrap();
        let line = format!("CLUSTER MEET 127.0.0.1 {} {bus}", pair.primary.port());
        run(&mut pair.watcher, &line, OK);
        wait_for(&mut pair.watcher, "CLUSTER NODES", &id);
        wait_for(&mut pair.watcher, &format!("CLUSTER REPLICATE {id}"), "OK");
        pair.wait_for_link();
        wait_for(&mut pair.watcher, "CLUSTER INFO", "cluster_state:ok");
        wait_for(&mut pair.writer, "CLUSTER INFO", "cluster_state:ok");
        run(&mut pair.reader, "READONLY", OK);
        pair
    }

    fn wait_for_link(&mut self) {
        let part = "master_link_status:up";
        wait_for(&mut self.watcher, "INFO replication", part);
    }

    fn read(&mut self, keys: &str) {
        let ids = " 0".repeat(keys.split(' ').count());
        let line = format!("XREAD BLOCK 0 STREAMS {keys}{ids}");
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        self.reader.send(&request(&words));
        wait_for(&mut self.watcher, "INFO clients", "blocked_clients:1");
    }

    fn write(&mut self, words: &[&[u8]]) {
        let reply = ask(&mut self.writer, words);
        assert_ne!(reply[0], b'-', "{}", reply.escape_ascii());
    }

    fn write_lines(&mut self, lines: &[&str]) {
        for line in lines {
            let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
            self.write(&words);
        }
    }

    fn expect_news(&mut self, key: &str) {
        self.reader.expect_reply_within(&news(key), PATIENCE);
        wait_for(&mut self.watcher, "INFO clients", "blocked_clients:0");
    }

    fn check(&mut self, key: &str, lines: &[&str]) {
        self.read(key);
        self.write_lines(lines);
        self.expect_news(key);
    }
}

#[test]
fn a_new_entry_wakes_a_reader_on_a_replica() {
    let mut pair = Pair::start();
    pair.check("added", &["XADD added 1-1 foo bar"]);
    let lines = ["MULTI", "SET other 1", "XADD together 1-1 foo bar", "EXEC"];
    pair.check("together", &lines);
    pair.read("script");
    let script = b"return redis.call('XADD', KEYS[1], '1-1', 'foo', 'bar')";
    pair.write(&[b"EVAL", script, b"1", b"script"]);
    pair.expect_news("script");
    run(&mut pair.writer, "WAIT 1 10000", b":1\r\n");
}

#[test]
fn a_stream_put_in_place_wakes_a_reader_on_a_replica() {
    let mut pair = Pair::start();
    pair.write_lines(&["XADD first 1-1 foo bar"]);
    pair.check("copied", &["COPY first copied"]);
    pair.check("renamed", &["RENAME first renamed"]);
    let dump = ask_line(&mut pair.writer, "DUMP renamed");
    pair.read("restored");
    pair.write(&[b"RESTORE", b"restored", b"0", &dump]);
    pair.expect_news("restored");
    pair.write_lines(&["SELECT 1", "XADD moved 1-1 foo bar", "SELECT 0"]);
    pair.check("moved", &["SELECT 1", "MOVE moved 0", "SELECT 0"]);
    pair.write_lines(&["SELECT 1", "XADD swapped 1-1 foo bar", "SELECT 0"]);
    pair.check("swapped", &["SWAPDB 0 1"]);
}

#[test]
fn a_reader_on_a_replica_is_told_of_a_wrong_type() {
    let mut pair = Pair::start();
    pair.read("text stream");
    pair.write_lines(&["SET text 1", "XADD stream 1-1 foo bar"]);
    pair.reader.expect_reply_within(WRONG_TYPE, PATIENCE);
}

#[test]
fn a_whole_copy_wakes_a_reader_on_a_replica() {
    let mut pair = Pair::start();
    pair.read("copied");
    pair.replica.pause();
    pair.primary.kill();
    pair.primary.start_again();
    pair.writer = pair.primary.connect("new primary: ");
    pair.write_lines(&["XADD copied 1-1 foo bar"]);
    pair.replica.go_on();
    pair.expect_news("copied");
}

#[test]
fn a_new_entry_wakes_a_reader_on_a_replica_of_a_cluster() {
    let mut pair = Pair::start_in_cluster();
    pair.check("added", &["XADD added 1-1 foo bar"]);
}
