use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(30);
const PAUSE: Duration = Duration::from_millis(5);
const SLOW: &str = "redis.call('INCR', KEYS[1])
    local start = os.clock()
    while os.clock() < start + 3 do end
    return redis.call('INCR', KEYS[1])";

struct Member {
    server: OwnServer,
    connection: Connection,
    bus_port: u16,
    id: String,
}

fn receive(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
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
        arguments.extend(["--cluster-node-timeout", "2000"]);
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

fn pause_others([_, replica, other]: &[Member; 3]) {
    other.server.pause();
    replica.server.pause();
}

fn wait_until_down(primary: &mut Member) {
    primary.wait_for("SET foo 2", "-CLUSTERDOWN The cluster is down");
}

#[test]
fn a_script_with_a_key_is_refused_as_soon_as_a_write_is() {
    let mut members = create();
    pause_others(&members);
    let primary = &mut members[0];
    wait_until_down(primary);
    let script = "return redis.call('SET', KEYS[1], '1')";
    send_words(&mut primary.connection, &["EVAL", script, "1", "foo"]);
    let reply = receive(&mut primary.connection);
    assert_eq!(reply, "-CLUSTERDOWN The cluster is down");
}

#[test]
fn a_transaction_that_has_begun_runs_to_its_end() {
    let mut members = create();
    let primary = &mut members[0];
    primary.check("MULTI", "+OK");
    primary.check("INCR foo", "+QUEUED");
    for script in [SLOW, "return redis.call('INCR', KEYS[1])"] {
        send_words(&mut primary.connection, &["EVAL", script, "1", "foo"]);
        assert_eq!(receive(&mut primary.connection), "+QUEUED");
    }
    primary.check("INCR foo", "+QUEUED");
    pause_others(&members);
    let primary = &mut members[0];
    send(&mut primary.connection, "EXEC");
    let count = primary.connection.receive_exactly_within(4, LONGEST_WAIT);
    assert_eq!(count, b"*4\r\n", "{}", String::from_utf8_lossy(&count));
    for reply in [":1", ":3", ":4", ":5"] {
        assert_eq!(receive(&mut primary.connection), reply);
    }
    wait_until_down(primary);
}
