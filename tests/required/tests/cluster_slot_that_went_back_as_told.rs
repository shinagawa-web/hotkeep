use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(15);
const TIME_TO_BE_TOLD: Duration = Duration::from_secs(3);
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

    fn field_of(&mut self, id: &str, number: usize) -> String {
        let text = ask(&mut self.connection, "CLUSTER NODES");
        let line = text.lines().find(|line| line.starts_with(id));
        let field = line.and_then(|line| line.split(' ').nth(number));
        field.unwrap_or_default().into()
    }
}

fn create(ranges: [&str; 3]) -> [Member; 3] {
    let mut members = ranges.map(|_| Member::start());
    let [port, bus_port] = [members[0].server.port(), members[0].bus_port];
    for (number, (member, range)) in members.iter_mut().zip(ranges).enumerate() {
        member.check(&format!("CLUSTER ADDSLOTSRANGE {range}"), "+OK");
        member.check(&format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1), "+OK");
    }
    for member in &mut members[1..] {
        member.check(&format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}"), "+OK");
    }
    let ids = members.each_ref().map(|member| member.id.clone());
    for member in &mut members {
        member.wait_for_members(3);
        member.wait_for("CLUSTER INFO", "cluster_size:3");
        for (id, epoch) in ids.iter().zip(["1", "2", "3"]) {
            wait_until(|| member.field_of(id, 6) == epoch);
            wait_until(|| member.field_of(id, 7) == "connected");
        }
    }
    members
}

#[test]
fn a_claim_told_by_another_server_does_not_keep_a_slot_that_went_back() {
    let [first, second, other] = &mut create(["0 8191", "8192 12182", "12183 16383"]);
    let (one, two) = (first.id.clone(), second.id.clone());
    second.check(&format!("CLUSTER SETSLOT 8191 IMPORTING {one}"), "+OK");
    first.check(&format!("CLUSTER SETSLOT 8191 MIGRATING {two}"), "+OK");
    second.check(&format!("CLUSTER SETSLOT 8191 NODE {two}"), "+OK");
    first.check(&format!("CLUSTER SETSLOT 8191 NODE {two}"), "+OK");
    wait_until(|| first.field_of(&two, 6) == "4");
    first.check(&format!("CLUSTER SETSLOT 8191 IMPORTING {two}"), "+OK");
    second.server.kill();
    first.check(&format!("CLUSTER SETSLOT 8191 NODE {one}"), "+OK");
    wait_until(|| other.field_of(&one, 8) == "0-8191");
    first.server.pause();
    second.server.start_again();
    second.connection = second.server.connect("member: ");
    sleep(TIME_TO_BE_TOLD);
    first.server.go_on();
    wait_until(|| second.field_of(&one, 8) == "0-8191");
    assert_eq!(second.field_of(&two, 8), "8192-12182");
    assert_eq!(first.field_of(&one, 8), "0-8191");
}
