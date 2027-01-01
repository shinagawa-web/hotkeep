use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const FAILOVER_LIMIT: Duration = Duration::from_secs(6);
const PAUSE: Duration = Duration::from_millis(5);
const START: Duration = Duration::from_millis(300);
const LAST_KEY: &str = "k176";
const FIRST_KEY: &str = "k126";
const LONG_SCRIPT: &str = "redis.call('EXISTS', KEYS[1]) \
    local stop = os.clock() + ARGV[2] / 1000 \
    while os.clock() < stop do end \
    return redis.call('INCR', ARGV[1])";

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

fn send(connection: &mut Connection, line: &str) {
    send_words(connection, &line.split(' ').collect::<Vec<_>>());
}

fn send_words(connection: &mut Connection, words: &[&str]) {
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    connection.send(&request(&words));
}

fn ask(connection: &mut Connection, line: &str) -> String {
    send(connection, line);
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
        arguments.extend(["--cluster-node-timeout", "8000"]);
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
}

fn create() -> [Member; 3] {
    let mut members = [(); 3].map(|()| Member::start());
    for (number, member) in members.iter_mut().enumerate() {
        let line = format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1);
        member.check(&line, "+OK");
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

fn run_long(connection: &mut Connection, key: &str, time: &str) {
    send_words(connection, &["EVAL", LONG_SCRIPT, "1", LAST_KEY, key, time]);
}

#[test]
fn a_script_that_runs_when_a_failover_starts_writes_a_key_it_did_not_declare() {
    let [mut primary, mut replica, _other] = create();
    primary.check("CONFIG SET busy-reply-threshold 60000", "+OK");
    let mut script = primary.server.connect("script: ");
    run_long(&mut script, LAST_KEY, "1");
    assert_eq!(receive(&mut script), ":1");
    run_long(&mut script, FIRST_KEY, "1500");
    sleep(START);
    replica.check("CLUSTER FAILOVER", "+OK");
    assert_eq!(receive(&mut script), ":1");
    replica.finish_failover();
    let read = format!("GET {FIRST_KEY}");
    wait_until(|| ask(&mut replica.connection, &read) == "1");
}
