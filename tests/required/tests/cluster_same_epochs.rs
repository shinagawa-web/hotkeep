use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(15);
const SLOT: &str = "12182";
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

    fn sees_owner(&mut self, owner: &str) -> bool {
        let text = ask(&mut self.connection, "CLUSTER NODES");
        let mut lines = text.lines().filter(|line| line.starts_with(owner));
        lines.any(|line| line.contains(&format!(" {SLOT}")))
    }

    fn epoch_of(&mut self, id: &str) -> String {
        let text = ask(&mut self.connection, "CLUSTER NODES");
        let line = text.lines().find(|line| line.starts_with(id));
        line.unwrap().split(' ').nth(6).unwrap().into()
    }

    fn start_again(&mut self) {
        self.server.start_again();
        self.connection = self.server.connect("again: ");
    }

    fn go_on(&mut self) {
        self.server.go_on();
        self.wait_for("PING", "+PONG");
    }
}

fn create() -> [Member; 4] {
    let mut members = [(); 4].map(|()| Member::start());
    members.sort_by(|one, other| other.id.cmp(&one.id));
    let [port, bus_port] = [members[0].server.port(), members[0].bus_port];
    let ranges = ["12182 12182", "0 8191", "8192 12181"];
    for (member, range) in members.iter_mut().zip(ranges) {
        member.check(&format!("CLUSTER ADDSLOTSRANGE {range}"), "+OK");
    }
    for (number, member) in members.iter_mut().enumerate() {
        member.check(&format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1), "+OK");
    }
    for member in &mut members[1..] {
        member.check(&format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}"), "+OK");
    }
    let ids = members.each_ref().map(|member| member.id.clone());
    for member in &mut members {
        member.wait_for_members(4);
        member.wait_for("CLUSTER INFO", "cluster_size:3");
        for (id, epoch) in ids.iter().zip(["1", "2", "3", "4"]) {
            wait_until(|| member.epoch_of(id) == epoch);
        }
    }
    let line = format!("CLUSTER REPLICATE {}", ids[1]);
    members[3].check(&line, "+OK");
    for member in &mut members {
        member.wait_for("CLUSTER NODES", &format!("slave {}", ids[1]));
    }
    members[3].wait_for("INFO replication", "master_link_status:up");
    members
}

#[test]
fn a_replica_takes_over_a_slot_that_was_taken_with_the_epoch_of_its_giver() {
    let mut members = create();
    let [giver, taker, third, replica] = &mut members;
    for member in [&*taker, &*third] {
        member.server.kill();
    }
    giver.check("CLUSTER BUMPEPOCH", "+BUMPED 5");
    wait_until(|| replica.epoch_of(&giver.id) == "5");
    for member in [&*giver, &*replica] {
        member.server.pause();
    }
    for member in [&mut *taker, &mut *third] {
        member.start_again();
    }
    let line = format!("CLUSTER SETSLOT {SLOT} IMPORTING {}", giver.id);
    taker.check(&line, "+OK");
    let line = format!("CLUSTER SETSLOT {SLOT} NODE {}", taker.id);
    taker.check(&line, "+OK");
    assert_eq!(taker.epoch_of(&taker.id.clone()), "5");
    replica.go_on();
    wait_until(|| replica.epoch_of(&taker.id) == "5");
    taker.wait_for("CLUSTER INFO", "cluster_state:ok");
    taker.wait_for("SET foo 1", "+OK");
    replica.wait_for("INFO replication", "master_link_status:up");
    taker.check(&line, "+OK");
    wait_until(|| ask(&mut replica.connection, "DBSIZE") == ":1");
    replica.check("CLUSTER FAILOVER TAKEOVER", "+OK");
    giver.go_on();
    let id = replica.id.clone();
    for member in [&mut *giver, &mut *replica] {
        wait_until(|| member.sees_owner(&id));
    }
    replica.check("GET foo", "1");
}
