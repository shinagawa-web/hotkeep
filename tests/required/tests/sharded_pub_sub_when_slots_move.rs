use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, free_port, request, run, start_server_with};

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

fn told(kind: &str, channel: &str, last: &[u8]) -> Vec<u8> {
    let [kind, channel] = [kind, channel].map(|text| bulk(text.as_bytes()));
    [b"*3\r\n", &kind[..], &channel, last].concat()
}

fn subscribe(member: &Member, channels: &[&str]) -> Connection {
    let mut subscriber = member.server.connect("subscriber: ");
    for (number, channel) in channels.iter().enumerate() {
        let count = format!(":{}\r\n", number + 1);
        let reply = told("ssubscribe", channel, count.as_bytes());
        run(&mut subscriber, &format!("SSUBSCRIBE {channel}"), &reply);
    }
    subscriber
}

fn expect_end(subscriber: &mut Connection, channel: &str, count: &[u8]) {
    subscriber.expect_reply_within(&told("sunsubscribe", channel, count), LONGEST_WAIT);
}

#[test]
fn a_moved_slot_ends_only_its_own_channels() {
    let mut members = create();
    let mut subscriber = subscribe(&members[0], &["ch2", "mychannel2"]);
    let mut of_replica = subscribe(&members[2], &["ch2"]);
    let [old, new, _] = &mut members;
    let line = format!("CLUSTER SETSLOT 5801 NODE {}", new.id);
    old.check(&line);
    expect_end(&mut subscriber, "ch2", b":1\r\n");
    new.check(&line);
    expect_end(&mut of_replica, "ch2", b":0\r\n");
    run(&mut old.connection, "SPUBLISH mychannel2 hello", b":1\r\n");
    subscriber.expect_reply(&told("smessage", "mychannel2", &bulk(b"hello")));
}

#[test]
fn a_deleted_slot_ends_its_channels() {
    let mut members = create();
    let mut subscriber = subscribe(&members[0], &["ch2"]);
    members[0].check("CLUSTER DELSLOTS 5801");
    expect_end(&mut subscriber, "ch2", b":0\r\n");
    run(&mut subscriber, "PING", b"+PONG\r\n");
    let line = "PUBSUB SHARDNUMSUB ch2";
    run(&mut subscriber, line, b"*2\r\n$3\r\nch2\r\n:0\r\n");
}

#[test]
fn a_replica_that_changes_its_shard_ends_its_channels() {
    let mut members = create();
    let mut subscriber = subscribe(&members[2], &["ch2"]);
    let [_, other, replica] = &mut members;
    replica.check(&format!("CLUSTER REPLICATE {}", other.id));
    expect_end(&mut subscriber, "ch2", b":0\r\n");
}
