use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(60);
const TELLING_TIME: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);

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

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let line = receive_line(connection);
    let Some(length) = line.strip_prefix('$') else {
        return line;
    };
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap().trim_end().into()
}

fn wait_until(limit: Duration, mut is_done: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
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

    fn check(&mut self, line: &str) {
        assert_eq!(ask(&mut self.connection, line), "+OK", "{line}");
    }

    fn wait_for(&mut self, line: &str, part: &str) {
        wait_until(LONGEST_WAIT, || {
            ask(&mut self.connection, line).contains(part)
        });
    }

    fn wait_for_members(&mut self, count: usize) {
        wait_until(LONGEST_WAIT, || {
            let nodes = ask(&mut self.connection, "CLUSTER NODES");
            nodes.matches('@').count() == count && !nodes.contains("handshake")
        });
    }

    fn shows(&mut self, replica: &str, primary: &str) -> bool {
        let nodes = ask(&mut self.connection, "CLUSTER NODES");
        let mut lines = nodes.lines().filter(|line| line.starts_with(replica));
        lines.any(|line| line.contains(&format!("slave {primary} ")))
    }

    fn start_again(&mut self) {
        self.server.start_again();
        self.connection = self.server.connect("member: ");
    }
}

fn create() -> [Member; 4] {
    let mut members = [(); 4].map(|()| Member::start());
    for (number, member) in members.iter_mut().enumerate() {
        member.check(&format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1));
    }
    members[0].check("CLUSTER ADDSLOTSRANGE 0 16383");
    for first in 0..members.len() {
        for second in first + 1..members.len() {
            let (port, bus_port) = (members[second].server.port(), members[second].bus_port);
            members[first].check(&format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}"));
        }
    }
    for member in &mut members {
        member.wait_for_members(4);
        member.wait_for("CLUSTER INFO", "cluster_state:ok");
    }
    let [primary, replica, ..] = &mut members;
    let (primary, id) = (primary.id.clone(), replica.id.clone());
    replica.check(&format!("CLUSTER REPLICATE {primary}"));
    replica.wait_for("INFO replication", "master_link_status:up");
    for member in &mut members {
        wait_until(LONGEST_WAIT, || member.shows(&id, &primary));
    }
    members
}

fn check_all_are_told(members: &mut [Member; 4]) {
    let [old, new] = [0, 1].map(|at| members[at].id.clone());
    wait_until(LONGEST_WAIT, || members[0].shows(&old, &new));
    wait_until(TELLING_TIME, || {
        members.iter_mut().all(|member| member.shows(&old, &new))
    });
}

#[test]
fn all_are_told_of_a_failover_by_hand() {
    let mut members = create();
    members[1].check("CLUSTER FAILOVER");
    check_all_are_told(&mut members);
}

#[test]
fn all_are_told_of_a_forced_failover() {
    let mut members = create();
    members[1].check("CLUSTER FAILOVER FORCE");
    check_all_are_told(&mut members);
}

#[test]
fn all_are_told_of_a_takeover() {
    let mut members = create();
    members[1].check("CLUSTER FAILOVER TAKEOVER");
    check_all_are_told(&mut members);
}

#[test]
fn all_are_told_when_an_old_primary_comes_back() {
    let mut members = create();
    members[0].server.kill();
    members[1].check("CLUSTER FAILOVER TAKEOVER");
    members[1].wait_for("INFO replication", "role:master");
    members[0].start_again();
    check_all_are_told(&mut members);
}
