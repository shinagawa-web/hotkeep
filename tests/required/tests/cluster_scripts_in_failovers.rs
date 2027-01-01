use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(30);
const FAILOVER_LIMIT: Duration = Duration::from_secs(6);
const PAUSE: Duration = Duration::from_millis(5);
const START: Duration = Duration::from_millis(50);
const SOON: Duration = Duration::from_millis(100);
const SHORT_START: Duration = Duration::from_millis(30);
const SHORT_SCRIPT: Duration = Duration::from_millis(150);
const LONG_WAITS: [Duration; 3] = [
    Duration::from_millis(400),
    Duration::from_millis(1500),
    Duration::from_millis(4000),
];
const TRIES: usize = 12;
const FIRST_KEY: &str = "k596";
const LONG_SCRIPT: &str = "redis.pcall('EXISTS', ARGV[1]) \
    local stop = os.clock() + ARGV[2] / 1000 \
    while os.clock() < stop do end \
    return 1";
const WRITE: &str = "return redis.call('INCR', KEYS[1])";
const WRITE_HASH: &str = "61636018f4e6b5817b89791bbed242f93fa089e3";
const READ: &str = "return redis.call('EXISTS', KEYS[1])";
const LIBRARY: &str = "#!lua name=counts\n\
    server.register_function('write', function(keys) \
        return server.call('INCR', keys[1]) end) \
    server.register_function{function_name='read', callback=function(keys) \
        return server.call('EXISTS', keys[1]) end, flags={'no-writes'}}";

struct Member {
    server: OwnServer,
    connection: Connection,
    bus_port: u16,
    id: String,
}

fn receive(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly_within(1, LONGEST_WAIT));
    }
    let line = String::from_utf8(line).unwrap();
    let line = line.trim_end();
    let Some(length) = line.strip_prefix('$') else {
        return line.into();
    };
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap().trim_end().into()
}

fn send(connection: &mut Connection, words: &[&str]) {
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    connection.send(&request(&words));
}

fn ask(connection: &mut Connection, line: &str) -> String {
    send(connection, &line.split(' ').collect::<Vec<_>>());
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

    fn finish_failover(&mut self) {
        let mut next = Instant::now() + FAILOVER_LIMIT;
        wait_until(|| {
            if Instant::now() > next {
                ask(&mut self.connection, "CLUSTER FAILOVER");
                next = Instant::now() + FAILOVER_LIMIT;
            }
            ask(&mut self.connection, "INFO replication").contains("role:master")
        });
    }

    fn load(&mut self, script: &str) -> String {
        send(&mut self.connection, &["SCRIPT", "LOAD", script]);
        receive(&mut self.connection)
    }

    fn load_library(&mut self) {
        send(&mut self.connection, &["FUNCTION", "LOAD", LIBRARY]);
        assert_eq!(receive(&mut self.connection), "counts");
    }

    fn holds_writes(&self) -> bool {
        let mut connection = self.start_with(&["SET", "a", "1"]);
        connection.receive_for(SOON).0.is_empty()
    }

    fn start_with(&self, words: &[&str]) -> Connection {
        let mut connection = self.server.connect("script: ");
        send(&mut connection, words);
        connection
    }
}

fn run_long(connection: &mut Connection, key: &str, time: Duration) {
    let time = time.as_millis().to_string();
    send(connection, &["EVAL", LONG_SCRIPT, "0", key, &time]);
}

fn create() -> [Member; 3] {
    let mut members = [(); 3].map(|()| Member::start());
    for (number, member) in members.iter_mut().enumerate() {
        let line = format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1);
        member.check(&line, "+OK");
        member.check("CONFIG SET busy-reply-threshold 60000", "+OK");
    }
    let [primary, replica, other] = &mut members;
    primary.check("CLUSTER ADDSLOTSRANGE 1 16383", "+OK");
    other.check("CLUSTER ADDSLOTS 0", "+OK");
    for member in [&mut *replica, &mut *other] {
        let (port, bus_port) = (primary.server.port(), primary.bus_port);
        let line = format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}");
        member.check(&line, "+OK");
    }
    for member in [&mut *primary, &mut *replica, &mut *other] {
        member.wait_for_members(3);
        member.wait_for("CLUSTER INFO", "cluster_state:ok");
    }
    replica.check(&format!("CLUSTER REPLICATE {}", primary.id), "+OK");
    replica.wait_for("INFO replication", "master_link_status:up");
    primary.wait_for("CLUSTER NODES", &format!("slave {}", primary.id));
    members
}

fn read_all(primary: &mut Member) {
    let hash = primary.load(READ);
    let scripts = [["EVAL_RO", READ], ["EVALSHA_RO", &hash]];
    let functions = [["FCALL_RO", "read"], ["FCALL", "read"]];
    for [name, script] in scripts.into_iter().chain(functions) {
        let mut connection = primary.start_with(&[name, script, "1", "foo"]);
        assert_eq!(receive(&mut connection), ":0", "{name}");
    }
}

fn find_apart(primary: &Member, replica: &mut Member) -> [Connection; 2] {
    let mut listener = primary.start_with(&["SUBSCRIBE", "news"]);
    listener.expect_reply(b"*3\r\n$9\r\nsubscribe\r\n$4\r\nnews\r\n:1\r\n");
    let mut found = Vec::<Connection>::new();
    for left in (0..TRIES).rev() {
        let mut next = primary.start_with(&["PING"]);
        assert_eq!(receive(&mut next), "+PONG");
        run_long(&mut next, FIRST_KEY, SHORT_SCRIPT);
        sleep(SHORT_START);
        ask(&mut replica.connection, &format!("PUBLISH news <{left}>"));
        let (news, _) = listener.receive_for(START);
        let mut is_apart = String::from_utf8_lossy(&news).contains(&format!("<{left}>"));
        for other in &mut found {
            send(other, &["PING"]);
            let is_served = !other.receive_for(SHORT_START).0.is_empty();
            is_apart &= is_served;
            if !is_served {
                assert_eq!(receive(other), "+PONG");
            }
        }
        assert_eq!(receive(&mut next), ":1");
        if is_apart || left < 2 {
            found.push(next);
        }
        if found.len() == 2 {
            break;
        }
    }
    found.try_into().ok().unwrap()
}

fn start_failover(primary: &Member, replica: &mut Member, other: &Member) {
    other.server.pause();
    replica.check("CLUSTER FAILOVER", "+OK");
    wait_until(|| primary.holds_writes());
}

fn while_failover_starts(words: &[&str], is_in_multi: bool) {
    let mut waits = LONG_WAITS.into_iter();
    let is_done = waits.any(|time| runs_past_the_start(words, is_in_multi, time));
    assert!(
        is_done,
        "every long script ended before the failover started"
    );
}

fn runs_past_the_start(words: &[&str], is_in_multi: bool, time: Duration) -> bool {
    let [mut primary, mut replica, other] = create();
    primary.load(WRITE);
    primary.load_library();
    let [mut long, mut waiting] = find_apart(&primary, &mut replica);
    let (mut last, mut key) = (words, FIRST_KEY);
    if is_in_multi {
        assert_eq!(ask(&mut waiting, "MULTI"), "+OK");
        send(&mut waiting, words);
        assert_eq!(receive(&mut waiting), "+QUEUED");
        (last, key) = (&["EXEC"], "foo");
    }
    run_long(&mut long, key, time);
    sleep(START);
    send(&mut waiting, last);
    sleep(START);
    start_failover(&primary, &mut replica, &other);
    let (early, _) = long.receive_for(PAUSE);
    if early.is_empty() {
        assert_eq!(receive(&mut long), ":1");
    }
    sleep(SOON);
    other.server.go_on();
    expect_written_or_moved(&mut waiting, &replica);
    replica.finish_failover();
    early.is_empty()
}

fn expect_written_or_moved(connection: &mut Connection, replica: &Member) {
    let mut reply = receive(connection);
    if reply == "*1" {
        reply = receive(connection);
    }
    let moved = format!("-MOVED 12182 127.0.0.1:{}", replica.server.port());
    assert!([":1", &moved].contains(&&*reply), "{reply}");
}

#[test]
fn eval_waits_for_a_failover_that_starts_before_its_locks() {
    while_failover_starts(&["EVAL", WRITE, "1", "foo"], false);
}

#[test]
fn evalsha_waits_for_a_failover_that_starts_before_its_locks() {
    while_failover_starts(&["EVALSHA", WRITE_HASH, "1", "foo"], false);
}

#[test]
fn fcall_waits_for_a_failover_that_starts_before_its_locks() {
    while_failover_starts(&["FCALL", "write", "1", "foo"], false);
}

#[test]
fn eval_in_multi_waits_for_a_failover_that_starts_before_its_locks() {
    while_failover_starts(&["EVAL", WRITE, "1", "foo"], true);
}

#[test]
fn evalsha_in_multi_waits_for_a_failover_that_starts_before_its_locks() {
    while_failover_starts(&["EVALSHA", WRITE_HASH, "1", "foo"], true);
}

#[test]
fn fcall_in_multi_waits_for_a_failover_that_starts_before_its_locks() {
    while_failover_starts(&["FCALL", "write", "1", "foo"], true);
}

#[test]
fn only_scripts_that_may_write_wait_during_a_failover() {
    let [mut primary, mut replica, other] = create();
    primary.load_library();
    start_failover(&primary, &mut replica, &other);
    read_all(&mut primary);
    let mut waiting = primary.start_with(&["FCALL", "write", "1", "foo"]);
    sleep(SOON);
    other.server.go_on();
    expect_written_or_moved(&mut waiting, &replica);
}
