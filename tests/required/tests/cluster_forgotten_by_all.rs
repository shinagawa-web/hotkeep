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

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    receive(connection)
}

#[track_caller]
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
        arguments.extend(["--cluster-require-full-coverage", "no"]);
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

    fn knows(&mut self, id: &str) -> bool {
        let text = ask(&mut self.connection, "CLUSTER NODES");
        text.lines().any(|line| line.starts_with(id))
    }
}

fn join<const COUNT: usize>(slots: [&str; COUNT]) -> [Member; COUNT] {
    let mut members = slots.map(|_| Member::start());
    let [port, bus_port] = [members[0].server.port(), members[0].bus_port];
    for (number, (member, range)) in members.iter_mut().zip(slots).enumerate() {
        if !range.is_empty() {
            member.check(&format!("CLUSTER ADDSLOTSRANGE {range}"), "+OK");
        }
        member.check(&format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1), "+OK");
    }
    for member in &mut members[1..] {
        member.check(&format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}"), "+OK");
    }
    let count = slots.iter().filter(|range| !range.is_empty()).count();
    let ids = members.each_ref().map(|member| member.id.clone());
    for member in &mut members {
        for id in &ids {
            member.wait_for("CLUSTER NODES", id);
        }
        member.wait_for_members(COUNT);
        member.wait_for("CLUSTER INFO", &format!("cluster_size:{count}"));
        member.wait_for("CLUSTER INFO", "cluster_state:ok");
    }
    members
}

fn follow(members: &mut [Member], replica: usize, primary: usize) {
    let id = members[primary].id.clone();
    members[replica].check(&format!("CLUSTER REPLICATE {id}"), "+OK");
    for member in members.iter_mut() {
        member.wait_for("CLUSTER NODES", &format!("slave {id}"));
    }
    members[replica].wait_for("INFO replication", "master_link_status:up");
}

#[test]
fn the_others_forget_a_server_too() {
    let [first, second, third, dead] = &mut join(["0 5000", "5001 10000", "10001 16383", ""]);
    dead.server.kill();
    let line = format!("CLUSTER FORGET {}", dead.id);
    first.check(&line, "+OK");
    for member in [&mut *second, &mut *third] {
        wait_until(|| !member.knows(&dead.id));
    }
    for member in [first, second, third] {
        member.check(&line, "+OK");
        assert!(!member.knows(&dead.id));
    }
}

#[test]
fn a_replica_keeps_its_primary_that_the_others_forget() {
    let mut members = join(["0 5000", "5001 10000", "10001 16383", "", ""]);
    follow(&mut members, 3, 2);
    let [first, second, primary, replica, dead] = &mut members;
    dead.server.kill();
    primary.server.pause();
    for id in [&primary.id, &dead.id] {
        first.check(&format!("CLUSTER FORGET {id}"), "+OK");
    }
    for id in [&primary.id, &dead.id] {
        wait_until(|| !second.knows(id));
    }
    wait_until(|| !replica.knows(&dead.id));
    assert!(replica.knows(&primary.id));
}

#[test]
fn a_forgotten_server_can_be_met_again() {
    let [first, second, last] = &mut join(["0 8191", "8192 16383", ""]);
    first.check(&format!("CLUSTER FORGET {}", last.id), "+OK");
    wait_until(|| !second.knows(&last.id));
    let [port, bus_port] = [last.server.port(), last.bus_port];
    first.check(&format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}"), "+OK");
    wait_until(|| first.knows(&last.id));
}
