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

    fn line_of(&mut self, id: &str) -> String {
        let text = ask(&mut self.connection, "CLUSTER NODES");
        let line = text.lines().find(|line| line.starts_with(id));
        line.unwrap_or_default().into()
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

fn set_slot(member: &mut Member, action: &str, id: &str) {
    member.check(&format!("CLUSTER SETSLOT 12182 {action} {id}"), "+OK");
}

#[test]
fn an_import_ends_when_a_third_server_takes_the_slot() {
    let [owner, importer, third] = &mut join(["12182 16383", "0 8191", "8192 12181"]);
    set_slot(importer, "IMPORTING", &owner.id);
    let id = importer.id.clone();
    assert!(importer.line_of(&id).contains("[12182-<-"));
    set_slot(third, "IMPORTING", &owner.id);
    set_slot(third, "NODE", &third.id.clone());
    wait_until(|| importer.line_of(&third.id).ends_with(" 8192-12182"));
    wait_until(|| !importer.line_of(&id).contains('['));
}

#[test]
fn a_server_that_imports_a_slot_migrates_its_keys_without_asking() {
    let [owner, importer, third] = &mut join(["12182 12182", "0 8191", "8192 12181"]);
    set_slot(importer, "IMPORTING", &owner.id);
    set_slot(third, "IMPORTING", &owner.id);
    let migrate = format!("MIGRATE 127.0.0.1 {} foo 0 5000", third.server.port());
    importer.check(&migrate, "+NOKEY");
    importer.check("ASKING", "+OK");
    importer.check("SET foo 1", "+OK");
    importer.check(&migrate, "+OK");
    importer.check("DBSIZE", ":0");
    third.check("DBSIZE", ":1");
    let moved = format!("-MOVED 12182 127.0.0.1:{}", owner.server.port());
    importer.check("GET foo", &moved);
}
