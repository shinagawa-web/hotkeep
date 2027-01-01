use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(12);
const PAUSE: Duration = Duration::from_millis(5);
const SCRIPT_TIME: &str = "400";
const TIME_TO_ANSWER: Duration = Duration::from_millis(300);
const TIME_TO_REFUSE: Duration = Duration::from_millis(50);
const SLOT: &str = "11562";
const PUSH: &str = "return redis.call('RPUSH', KEYS[1], ARGV[1])";
const PUSH_UNNAMED: &str = "return redis.call('RPUSH', 'l', ARGV[1])";
const LONG_SCRIPT: &str = "redis.call('GET', KEYS[1]) \
    local stop = os.clock() + ARGV[1] / 1000 \
    while os.clock() < stop do end \
    return 1";

struct Member {
    server: OwnServer,
    connection: Connection,
    bus_port: u16,
    id: String,
}

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn receive(connection: &mut Connection) -> String {
    let line = receive_line(connection);
    let Some(length) = line.strip_prefix('$').filter(|length| *length != "-1") else {
        return line;
    };
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap().trim_end().into()
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    receive(connection)
}

fn wait_until(mut is_done: impl FnMut() -> bool) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while !is_done() {
        assert!(Instant::now() < deadline, "it takes too long");
        sleep(PAUSE);
    }
}

impl Member {
    fn start() -> Member {
        let bus_port = free_port().unwrap();
        let port = bus_port.to_string();
        let mut arguments = vec!["--cluster-enabled", "yes", "--cluster-port", &port];
        arguments.extend(["--cluster-config-file", "nodes.conf"]);
        arguments.extend(["--cluster-node-timeout", "15000"]);
        let server = start_server_with(&arguments, &[]);
        let mut connection = server.connect("member: ");
        let id = ask(&mut connection, "CLUSTER MYID");
        Member {
            server,
            connection,
            bus_port,
            id,
        }
    }

    fn check(&mut self, line: &str, reply: &str) {
        assert_eq!(ask(&mut self.connection, line), reply, "{line}");
    }

    fn wait_for(&mut self, line: &str, part: &str) {
        wait_until(|| ask(&mut self.connection, line).contains(part));
    }

    fn wait_for_members(&mut self, count: usize) {
        wait_until(|| {
            let nodes = ask(&mut self.connection, "CLUSTER NODES");
            nodes.matches('@').count() == count && !nodes.contains("handshake")
        });
    }

    fn send(&self, words: &[&str]) -> Connection {
        let mut connection = self.server.connect("writer: ");
        let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
        connection.send(&request(&words));
        connection
    }

    fn list(&mut self, key: &str) -> Vec<String> {
        self.check("ASKING", "+OK");
        let count = ask(&mut self.connection, &format!("LRANGE {key} 0 -1"));
        let count = count.strip_prefix('*').unwrap().parse().unwrap();
        let mut values = vec![String::new(); count];
        values.fill_with(|| receive(&mut self.connection));
        values
    }

    fn wait_for_key(&mut self, key: &str) {
        wait_until(|| {
            self.check("ASKING", "+OK");
            ask(&mut self.connection, &format!("EXISTS {key}")) == ":1"
        });
    }
}

struct Proxy {
    port: u16,
    is_open: Arc<AtomicBool>,
}

fn pass_on(mut from: TcpStream, mut to: TcpStream, is_open: Arc<AtomicBool>, holds: bool) {
    let mut bytes = [0; 4096];
    let mut seen: Vec<u8> = Vec::new();
    while let Ok(count @ 1..) = from.read(&mut bytes) {
        seen.extend(&bytes[..count]);
        if holds && seen.windows(7).any(|word| word == b"RESTORE") {
            is_open.store(false, SeqCst);
            seen.clear();
        }
        while !holds && !is_open.load(SeqCst) {
            sleep(PAUSE);
        }
        if to.write_all(&bytes[..count]).is_err() {
            return;
        }
    }
}

impl Proxy {
    fn start(target: &Member) -> Proxy {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let to = target.server.port();
        let is_open = Arc::new(AtomicBool::new(true));
        let state = is_open.clone();
        spawn(move || {
            let source = listener.accept().unwrap().0;
            let target = TcpStream::connect((Ipv4Addr::LOCALHOST, to)).unwrap();
            let [back, front] = [&source, &target].map(|stream| stream.try_clone().unwrap());
            let other = state.clone();
            spawn(move || pass_on(front, back, other, false));
            pass_on(source, target, state, true);
        });
        Proxy { port, is_open }
    }

    fn release(&self) {
        self.is_open.store(true, SeqCst);
    }

    fn migrate(&self, source: &Member, key: &str, limit: &str) -> Connection {
        let port = self.port.to_string();
        source.send(&["MIGRATE", "127.0.0.1", &port, key, "0", limit])
    }
}

fn take_early(connection: &mut Connection) -> String {
    let early = connection.receive_for(TIME_TO_ANSWER).0;
    String::from_utf8(early).unwrap()
}

fn finish(connection: &mut Connection, early: String) -> String {
    if early.is_empty() {
        receive(connection)
    } else {
        early
    }
}

fn open_slot(source: &mut Member, target: &mut Member) {
    let line = format!("CLUSTER SETSLOT {SLOT} IMPORTING {}", source.id);
    target.check(&line, "+OK");
    let line = format!("CLUSTER SETSLOT {SLOT} MIGRATING {}", target.id);
    source.check(&line, "+OK");
}

fn create() -> [Member; 2] {
    let mut members = [(); 2].map(|()| Member::start());
    for (number, member) in members.iter_mut().enumerate() {
        let line = format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1);
        member.check(&line, "+OK");
        member.check("CONFIG SET busy-reply-threshold 60000", "+OK");
    }
    let [source, target] = &mut members;
    source.check("CLUSTER ADDSLOTSRANGE 0 16383", "+OK");
    let (port, bus_port) = (target.server.port(), target.bus_port);
    source.check(&format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}"), "+OK");
    for member in [&mut *source, &mut *target] {
        member.wait_for_members(2);
        member.wait_for("CLUSTER INFO", "cluster_state:ok");
        member.wait_for("CLUSTER INFO", "cluster_slots_ok:16384");
    }
    members
}

fn push_while_moving(words: &[&str], value: &str) {
    let [mut source, mut target] = create();
    source.check("RPUSH l 1", ":1");
    source.check("SET {l}x 1", "+OK");
    open_slot(&mut source, &mut target);
    let proxy = Proxy::start(&target);
    let mut mover = proxy.migrate(&source, "l", "20000");
    target.wait_for_key("l");
    let mut writer = source.send(words);
    let early = take_early(&mut writer);
    let mut other = target.server.connect("other: ");
    for (line, reply) in [
        ("ASKING", "+OK"),
        ("MULTI", "+OK"),
        ("RPUSH l 3", "+QUEUED"),
    ] {
        assert_eq!(ask(&mut other, line), reply);
    }
    assert_eq!(ask(&mut other, "EXEC"), "*1");
    assert_eq!(receive(&mut other), ":2");
    proxy.release();
    assert_eq!(receive(&mut mover), "+OK");
    let reply = finish(&mut writer, early);
    let values = target.list("l");
    assert!(values.starts_with(&["1".into(), "3".into()]), "{values:?}");
    let is_there = values.iter().any(|known| known == value);
    assert_eq!(is_there, reply.starts_with(':'), "{reply} {values:?}");
}

#[test]
fn a_write_to_a_key_that_is_sent_is_not_lost() {
    push_while_moving(&["RPUSH", "l", "2"], "2");
}

#[test]
fn a_script_that_changes_a_key_that_is_sent_loses_nothing() {
    push_while_moving(&["EVAL", PUSH, "1", "l", "2"], "2");
}

#[test]
fn a_script_that_does_not_name_a_key_that_is_sent_loses_nothing() {
    push_while_moving(&["EVAL", PUSH_UNNAMED, "1", "{l}x", "2"], "2");
}

#[test]
fn a_script_without_keys_loses_nothing() {
    push_while_moving(&["EVAL", PUSH_UNNAMED, "0", "2"], "2");
}

#[test]
fn a_transaction_that_changes_a_key_that_is_sent_loses_nothing() {
    let [mut source, mut target] = create();
    source.check("RPUSH l 1", ":1");
    open_slot(&mut source, &mut target);
    let proxy = Proxy::start(&target);
    let mut writer = source.server.connect("writer: ");
    assert_eq!(ask(&mut writer, "MULTI"), "+OK");
    assert_eq!(ask(&mut writer, "RPUSH l 2"), "+QUEUED");
    let mut mover = proxy.migrate(&source, "l", "20000");
    target.wait_for_key("l");
    writer.send(&request(&[b"EXEC"]));
    let early = take_early(&mut writer);
    target.check("ASKING", "+OK");
    target.check("LPUSHX l 0", ":2");
    proxy.release();
    assert_eq!(receive(&mut mover), "+OK");
    let reply = finish(&mut writer, early);
    let mut expected = vec!["0", "1"];
    expected.extend(reply.starts_with('*').then_some("2"));
    assert_eq!(target.list("l"), expected);
}

#[test]
fn a_waiting_client_does_not_change_a_key_that_is_sent() {
    let [mut source, mut target] = create();
    source.check("RPUSH l 1", ":1");
    let line = format!("CLUSTER SETSLOT {SLOT} IMPORTING {}", source.id);
    target.check(&line, "+OK");
    let mut waiter = source.send(&["BLMOVE", "{l}from", "l", "LEFT", "RIGHT", "0"]);
    source.wait_for("INFO clients", "blocked_clients:1");
    let proxy = Proxy::start(&target);
    let mut mover = proxy.migrate(&source, "l", "20000");
    target.wait_for_key("l");
    let mut writer = source.send(&["RPUSH", "{l}from", "2"]);
    let early = take_early(&mut writer);
    target.check("ASKING", "+OK");
    target.check("RPUSH l 3", ":2");
    proxy.release();
    assert_eq!(receive(&mut mover), "+OK");
    assert_eq!(finish(&mut writer, early).trim_end(), ":1");
    assert_eq!(receive(&mut waiter), "2");
    assert_eq!(target.list("l"), ["1", "3"]);
    assert_eq!(source.list("l"), ["2"]);
}

#[test]
fn a_key_that_is_sent_is_not_replaced() {
    let [mut source, mut target] = create();
    source.check("RPUSH l 1", ":1");
    source.check("SET {l}x 1", "+OK");
    open_slot(&mut source, &mut target);
    let mut dumper = source.server.connect("dumper: ");
    dumper.send(&request(&[b"DUMP", b"{l}x"]));
    let length = receive_line(&mut dumper);
    let length: usize = length[1..].parse().unwrap();
    let value = dumper.receive_exactly(length + 2);
    let proxy = Proxy::start(&target);
    let mut mover = proxy.migrate(&source, "l", "20000");
    target.wait_for_key("l");
    dumper.send(&request(&[
        b"RESTORE",
        b"l",
        b"0",
        &value[..length],
        b"REPLACE",
    ]));
    let early = take_early(&mut dumper);
    proxy.release();
    assert_eq!(receive(&mut mover), "+OK");
    let reply = finish(&mut dumper, early);
    assert!(
        reply.starts_with("-ASK") || reply.starts_with("-TRYAGAIN"),
        "{reply}"
    );
    assert_eq!(target.list("l"), ["1"]);
    let port = target.server.port();
    let line = format!("MIGRATE 127.0.0.1 {port}  0 5000 REPLACE KEYS {{l}}x {{l}}x");
    source.check(&line, "+OK");
    target.wait_for_key("{l}x");
}

#[test]
fn a_write_goes_on_when_the_target_does_not_answer() {
    let [mut source, mut target] = create();
    source.check("RPUSH l 1", ":1");
    open_slot(&mut source, &mut target);
    let proxy = Proxy::start(&target);
    let mut mover = proxy.migrate(&source, "l", "1000");
    target.wait_for_key("l");
    let mut writer = source.send(&["RPUSH", "l", "2"]);
    assert!(receive(&mut mover).starts_with("-IOERR"));
    assert_eq!(receive(&mut writer), ":2");
    assert_eq!(source.list("l"), ["1", "2"]);
    proxy.release();
}

#[test]
fn a_key_moves_while_a_long_script_runs() {
    let [mut source, mut target] = create();
    source.check("RPUSH l 1", ":1");
    source.check("SET {l}x 1", "+OK");
    source.check("CONFIG SET busy-reply-threshold 50", "+OK");
    open_slot(&mut source, &mut target);
    let mut first = source.send(&["EVAL", LONG_SCRIPT, "1", "{l}x", "0"]);
    assert_eq!(receive(&mut first), ":1");
    let proxy = Proxy::start(&target);
    let mut mover = proxy.migrate(&source, "l", "20000");
    target.wait_for_key("l");
    let mut script = source.send(&["EVAL", LONG_SCRIPT, "1", "{l}x", SCRIPT_TIME]);
    let deadline = Instant::now() + 2 * TIME_TO_ANSWER;
    while Instant::now() < deadline {
        let reply = source.send(&["PING"]).receive_for(TIME_TO_REFUSE).0;
        if reply.starts_with(b"-BUSY") {
            break;
        }
    }
    proxy.release();
    assert_eq!(receive(&mut mover), "+OK");
    assert_eq!(receive(&mut script), ":1");
    source.check("EXISTS {l}x", ":1");
    assert_eq!(target.list("l"), ["1"]);
}
