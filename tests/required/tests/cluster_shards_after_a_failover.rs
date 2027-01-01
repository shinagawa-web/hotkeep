use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, free_port, request, run, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(60);
const PAUSE: Duration = Duration::from_millis(5);

struct Member {
    server: OwnServer,
    connection: Connection,
    bus_port: u16,
    id: String,
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    connection.send(&request(&[b"ECHO", b"end of reply"]));
    let mut reply = Vec::new();
    while !reply.ends_with(b"$12\r\nend of reply\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    String::from_utf8(reply).unwrap()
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
        let id = id.lines().nth(1).unwrap().into();
        Member {
            server,
            connection,
            bus_port,
            id,
        }
    }

    fn check(&mut self, line: &str) {
        run(&mut self.connection, line, OK);
    }

    fn wait_for(&mut self, line: &str, part: &str) {
        let deadline = Instant::now() + LONGEST_WAIT;
        while !ask(&mut self.connection, line).contains(part) {
            assert!(Instant::now() < deadline, "no {part} in {line}");
            sleep(PAUSE);
        }
    }

    fn wait_for_members(&mut self, count: usize) {
        let deadline = Instant::now() + LONGEST_WAIT;
        let mut nodes = String::new();
        while nodes.matches('@').count() != count || nodes.contains("handshake") {
            assert!(Instant::now() < deadline, "{nodes}");
            nodes = ask(&mut self.connection, "CLUSTER NODES");
            sleep(PAUSE);
        }
    }
}

fn create() -> [Member; 3] {
    let mut members = [(); 3].map(|()| Member::start());
    for (number, member) in members.iter_mut().enumerate() {
        member.check(&format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1));
    }
    members[0].check("CLUSTER ADDSLOTSRANGE 0 8191");
    members[1].check("CLUSTER ADDSLOTSRANGE 8192 16383");
    for (first, second) in [(0, 1), (0, 2), (1, 2)] {
        let (port, bus_port) = (members[second].server.port(), members[second].bus_port);
        members[first].check(&format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}"));
    }
    for member in &mut members {
        member.wait_for_members(3);
        member.wait_for("CLUSTER INFO", "cluster_state:ok");
    }
    let primary = members[0].id.clone();
    members[2].check(&format!("CLUSTER REPLICATE {primary}"));
    members[2].wait_for("INFO replication", "master_link_status:up");
    for member in &mut members {
        member.wait_for("CLUSTER NODES", &format!("slave {primary} "));
    }
    members
}

#[test]
fn a_shard_shows_its_slots_when_its_old_primary_is_down() {
    let mut members = create();
    let [old, other, new] = &mut members;
    old.server.kill();
    new.check("CLUSTER FAILOVER TAKEOVER");
    new.wait_for("INFO replication", "role:master");
    other.wait_for("CLUSTER SLOTS", &new.id);
    let reply = ask(&mut other.connection, "CLUSTER SHARDS");
    let shards: Vec<_> = reply.split("$5\r\nslots\r\n").skip(1).collect();
    assert_eq!(shards.len(), 2, "{reply}");
    let shard = shards.iter().find(|shard| shard.contains(&old.id));
    let shard = shard.unwrap();
    assert!(shard.starts_with("*2\r\n:0\r\n:8191\r\n"), "{shard}");
    assert!(shard.contains(&new.id), "{shard}");
}
