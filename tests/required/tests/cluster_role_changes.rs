use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(60);
const PAUSE: Duration = Duration::from_millis(5);
const SCRIPTS: [[Duration; 2]; 2] = [
    [Duration::from_millis(1000), Duration::from_millis(1300)],
    [Duration::from_millis(2500), Duration::from_millis(3000)],
];
const START: Duration = Duration::from_millis(200);
const LAST_SLOT: usize = 16_383;
const EARLY_KEY: &str = "k126";
const SCRIPT: &str = "local stop = os.clock() + ARGV[1] / 1000 \
    while os.clock() < stop do end \
    return redis.call('EXISTS', KEYS[1])";

struct Member {
    server: OwnServer,
    connection: Connection,
    bus_port: u16,
    id: String,
}

fn read(reply: &[u8]) -> Option<String> {
    let (line, rest) = str::from_utf8(reply).ok()?.split_once("\r\n")?;
    let Some(length) = line.strip_prefix('$') else {
        return Some(line.into());
    };
    let is_whole = rest.len() == length.parse::<usize>().unwrap() + 2;
    is_whole.then(|| rest.trim_end().into())
}

fn receive(connection: &mut Connection) -> String {
    let deadline = Instant::now() + LONGEST_WAIT;
    let mut reply = Vec::new();
    loop {
        reply.extend(connection.receive_for(PAUSE).0);
        if let Some(text) = read(&reply) {
            return text;
        }
        assert!(Instant::now() < deadline, "no reply");
    }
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
        arguments.extend(["--cluster-node-timeout", "60000"]);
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

    fn run_script(&self, key: &str, time: Duration) -> Connection {
        let mut connection = self.server.connect("script: ");
        let time = time.as_millis().to_string();
        send(&mut connection, &["EVAL", SCRIPT, "1", key, &time]);
        connection
    }

    fn moved(&self, slot: usize) -> String {
        format!("-MOVED {slot} 127.0.0.1:{}", self.server.port())
    }
}

fn create() -> [Member; 3] {
    let mut members = [(); 3].map(|()| Member::start());
    for (number, member) in members.iter_mut().enumerate() {
        let line = format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1);
        member.check(&line, "+OK");
    }
    let [primary, replica, other] = &mut members;
    primary.check(&format!("CLUSTER ADDSLOTSRANGE 0 {LAST_SLOT}"), "+OK");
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

#[test]
fn a_primary_that_becomes_a_replica_points_to_the_new_primary() {
    SCRIPTS.into_iter().any(changes_during_the_scripts);
}

fn changes_during_the_scripts([first_time, second_time]: [Duration; 2]) -> bool {
    let [mut primary, mut replica, mut other] = create();
    primary.check("CONFIG SET busy-reply-threshold 60000", "+OK");
    receive(&mut primary.run_script("c", Duration::ZERO));
    let mut open = primary.server.connect("transaction: ");
    assert_eq!(ask(&mut open, "MULTI"), "+OK");
    assert_eq!(ask(&mut open, "SET foo 1"), "+QUEUED");

    let mut first = primary.run_script("c", first_time);
    sleep(START);
    other.check(
        &format!("CLUSTER SETSLOT 7365 IMPORTING {}", primary.id),
        "+OK",
    );
    other.check(&format!("CLUSTER SETSLOT 7365 NODE {}", other.id), "+OK");
    primary.wait_for("CLUSTER NODES", "connected 7365");
    let mut second = primary.run_script(EARLY_KEY, second_time);
    sleep(START);
    replica.check("CLUSTER FAILOVER TAKEOVER", "+OK");
    let (early, _) = first.receive_for(PAUSE);

    let moved = replica.moved(12182);
    wait_until(|| {
        let reply = ask(&mut primary.connection, "SET foo 1");
        assert!(reply == "+OK" || reply == moved, "{reply}");
        reply == moved
    });
    assert_eq!(ask(&mut open, "EXEC"), moved);
    if early.is_empty() {
        receive(&mut first);
    }
    receive(&mut second);
    primary.wait_for("INFO replication", "role:slave");
    primary.check("SET foo 1", &moved);
    replica.check("SET foo 1", "+OK");
    early.is_empty()
}

#[test]
fn a_transaction_on_a_replica_of_a_cluster_points_to_the_primary() {
    let [mut primary, mut replica, _] = create();
    let mut open = primary.server.connect("transaction: ");
    assert_eq!(ask(&mut open, "MULTI"), "+OK");
    assert_eq!(ask(&mut open, "SET foo 1"), "+QUEUED");
    replica.check("CLUSTER FAILOVER TAKEOVER", "+OK");
    primary.wait_for("INFO replication", "role:slave");
    assert_eq!(ask(&mut open, "EXEC"), replica.moved(12182));
}
