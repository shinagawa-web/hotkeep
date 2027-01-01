use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const VALUE: usize = 1_000_000;
const CHANGES: usize = 40;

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
        arguments.extend(["--cluster-node-timeout", "1000"]);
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
}

fn create() -> [Member; 5] {
    let mut members = [(); 5].map(|()| Member::start());
    for (number, member) in members.iter_mut().enumerate() {
        let line = format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1);
        member.check(&line, "+OK");
    }
    let place = &members[0];
    let place = format!("127.0.0.1 {} {}", place.server.port(), place.bus_port);
    let slots = ["2 16383", "0 0", "1 1"];
    for (member, slots) in members.iter_mut().zip(slots) {
        member.check(&format!("CLUSTER ADDSLOTSRANGE {slots}"), "+OK");
    }
    for member in &mut members[1..] {
        member.check(&format!("CLUSTER MEET {place}"), "+OK");
    }
    for member in &mut members {
        member.wait_for_members(5);
        member.wait_for("CLUSTER INFO", "cluster_state:ok");
    }
    let primary = members[0].id.clone();
    for replica in &mut members[3..] {
        replica.check(&format!("CLUSTER REPLICATE {primary}"), "+OK");
        replica.wait_for("INFO replication", "master_link_status:up");
    }
    let line = format!("slave {primary}");
    for member in &mut members {
        wait_until(|| {
            let nodes = ask(&mut member.connection, "CLUSTER NODES");
            nodes.matches(&line).count() == 2
        });
    }
    members
}

fn write_much(primary: &mut Member) {
    let value = vec![b'v'; VALUE];
    for _ in 0..CHANGES {
        let words = [&b"SET"[..], b"large", &value];
        primary.connection.send(&request(&words));
        assert_eq!(receive(&mut primary.connection), "+OK");
    }
    primary.check("SET last change", "+OK");
    primary.check("WAIT 1 10000", ":1");
}

fn the_other_wins(behind: usize) {
    let mut members = create();
    members[behind].server.pause();
    write_much(&mut members[0]);
    members[0].server.kill();
    members[behind].server.go_on();
    let whole = 7 - behind;
    wait_until(|| members[3..].iter_mut().any(Member::is_primary));
    assert!(!members[behind].is_primary(), "old data has won");
    members[whole].wait_for("GET last", "change");
    let id = members[whole].id.clone();
    members[behind].wait_for("CLUSTER NODES", &format!("myself,slave {id}"));
}

#[test]
fn the_first_replica_does_not_win_with_old_data() {
    the_other_wins(3);
}

#[test]
fn the_second_replica_does_not_win_with_old_data() {
    the_other_wins(4);
}
