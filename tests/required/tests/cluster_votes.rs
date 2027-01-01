use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(15);
const PAUSE: Duration = Duration::from_millis(5);
const WATCHED: Duration = Duration::from_secs(1);
const SLOTS: usize = 16_384;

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
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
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

    fn is_primary(&mut self) -> bool {
        ask(&mut self.connection, "INFO replication").contains("role:master")
    }

    fn stays_a_replica(&mut self) {
        let start = Instant::now();
        while start.elapsed() < WATCHED {
            assert!(!self.is_primary(), "it took over without a majority");
            sleep(PAUSE);
        }
    }
}

fn meet(members: &mut [Member]) {
    let (first, others) = members.split_first_mut().unwrap();
    let place = format!("127.0.0.1 {} {}", first.server.port(), first.bus_port);
    for member in others {
        member.check(&format!("CLUSTER MEET {place}"), "+OK");
    }
    let count = members.len();
    for member in members {
        member.wait_for_members(count);
        member.wait_for("CLUSTER INFO", "cluster_state:ok");
    }
}

fn create(primaries: usize, without_slots: usize) -> (Member, Vec<Member>) {
    let count = primaries + without_slots + 1;
    let mut members: Vec<_> = (0..count).map(|_| Member::start()).collect();
    for (number, member) in members.iter_mut().enumerate() {
        let line = format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1);
        member.check(&line, "+OK");
    }
    for (number, member) in members[..primaries].iter_mut().enumerate() {
        let [first, next] = [number, number + 1].map(|part| part * SLOTS / primaries);
        let line = format!("CLUSTER ADDSLOTSRANGE {first} {}", next - 1);
        member.check(&line, "+OK");
    }
    meet(&mut members);
    let mut replica = members.pop().unwrap();
    replica.check(&format!("CLUSTER REPLICATE {}", members[0].id), "+OK");
    replica.wait_for("INFO replication", "master_link_status:up");
    let line = format!("slave {}", members[0].id);
    for member in &mut members {
        member.wait_for("CLUSTER NODES", &line);
    }
    for member in members.iter_mut().chain([&mut replica]) {
        wait_until(|| !ask(&mut member.connection, "CLUSTER NODES").contains("disconnected"));
    }
    (replica, members)
}

fn elect_with_stopped(replica: &mut Member, stopped: &[Member]) {
    for member in stopped {
        member.server.pause();
    }
    replica.check("CLUSTER FAILOVER FORCE", "+OK");
    replica.stays_a_replica();
    stopped.last().unwrap().server.go_on();
    wait_until(|| replica.is_primary());
}

#[test]
fn one_vote_of_three_elects_nobody() {
    let (mut replica, members) = create(3, 0);
    elect_with_stopped(&mut replica, &members[..2]);
}

#[test]
fn half_of_the_votes_elect_nobody() {
    let (mut replica, members) = create(4, 0);
    elect_with_stopped(&mut replica, &members[..2]);
}

#[test]
fn servers_without_slots_have_no_vote() {
    let (mut replica, members) = create(3, 2);
    elect_with_stopped(&mut replica, &members[..2]);
}
