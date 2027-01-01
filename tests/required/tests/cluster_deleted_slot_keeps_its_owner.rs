use std::net::Ipv4Addr;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(15);
const PAUSE: Duration = Duration::from_millis(5);
const TIME_TO_RELEASE: Duration = Duration::from_millis(1600);

struct Member {
    server: OwnServer,
    connection: Connection,
    bus_port: u16,
    id: String,
}

fn read_id(id: &str) -> Vec<u8> {
    let bytes = (0..id.len()).step_by(2);
    bytes
        .map(|at| u8::from_str_radix(&id[at..at + 2], 16).unwrap())
        .collect()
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
        arguments.extend(["--cluster-allow-replica-migration", "no"]);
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

    fn write_message(&mut self, epoch: u64, slots: &[usize]) -> Vec<u8> {
        let shard = ask(&mut self.connection, "CLUSTER MYSHARDID");
        let mut bytes = b"HKC4\0".to_vec();
        bytes.extend(read_id(&self.id));
        bytes.extend(Ipv4Addr::LOCALHOST.to_ipv6_mapped().octets());
        bytes.extend(self.server.port().to_be_bytes());
        bytes.extend(self.bus_port.to_be_bytes());
        bytes.push(0);
        bytes.extend(read_id(&self.id));
        bytes.extend(read_id(&shard));
        bytes.extend([0; 16]);
        bytes.extend(epoch.to_be_bytes());
        bytes.extend(epoch.to_be_bytes());
        let mut bits = [0; 2048];
        for slot in slots {
            bits[slot / 8] |= 1 << (slot % 8);
        }
        bytes.extend(bits);
        bytes.extend([0; 6]);
        bytes
    }

    fn hear(&mut self, message: &[u8]) {
        self.connection
            .send(&request(&[b"HOTKEEPMESSAGE", message]));
        self.connection.send(&request(&[b"PING"]));
        while receive(&mut self.connection) != "+PONG" {}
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
fn a_deleted_slot_keeps_its_owner_for_the_others_until_a_replica_takes_over() {
    let mut members = join(["12182 12183", "0 8191", "8192 12181", ""]);
    follow(&mut members, 3, 0);
    let [old, other, _, new] = &mut members;
    old.check("SET foo old", "+OK");
    wait_until(|| ask(&mut new.connection, "DBSIZE") == ":1");
    old.check("CLUSTER DELSLOTS 12182", "+OK");
    let message = old.write_message(1, &[12183]);
    let moved = format!("-MOVED 12182 127.0.0.1:{}", old.server.port());
    let end = Instant::now() + TIME_TO_RELEASE;
    while Instant::now() < end {
        for member in [&mut *other, &mut *new] {
            member.hear(&message);
            member.check("GET foo", &moved);
        }
        sleep(PAUSE);
    }
    new.check("CLUSTER FAILOVER TAKEOVER", "+OK");
    new.check("DEL foo", ":1");
    let moved = format!("-MOVED 12182 127.0.0.1:{}", new.server.port());
    wait_until(|| ask(&mut other.connection, "GET foo") == moved);
}
