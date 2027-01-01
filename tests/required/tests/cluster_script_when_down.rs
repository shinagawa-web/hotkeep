use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(15);
const PAUSE: Duration = Duration::from_millis(5);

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
        arguments.extend(["--cluster-node-timeout", "1500"]);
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

fn run_script(member: &mut Member, script: &str) -> String {
    send_words(&mut member.connection, &["EVAL", script, "0"]);
    receive(&mut member.connection)
}

#[test]
fn a_script_is_told_that_the_cluster_is_down() {
    let [mut primary, replica, other] = create();
    let write = "return redis.call('SeT', 'foo', '1')";
    assert_eq!(run_script(&mut primary, write), "+OK");
    other.server.pause();
    replica.server.pause();
    primary.wait_for("SET foo 2", "-CLUSTERDOWN The cluster is down");
    primary.wait_for("GET foo", "-CLUSTERDOWN The cluster is down");
    let set = "-ERR Can not execute a command 'set' while the cluster is down";
    let get = "-ERR Can not execute a command 'get' while the cluster is down";
    for (script, error) in [
        (write, set),
        ("return redis.pcall('SET', 'foo', '1')", set),
        ("return redis.call('GET', 'foo')", get),
    ] {
        let reply = run_script(&mut primary, script);
        assert!(reply.starts_with(error), "{reply}");
    }
}
