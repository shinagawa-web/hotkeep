use std::ops::RangeInclusive;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(15);
const PAUSE: Duration = Duration::from_millis(5);
const NEW_SLOT: usize = 16001;
const CHANGES: usize = 5;
const MOST_TIMES: u32 = 10;

struct Member {
    server: OwnServer,
    connection: Connection,
    bus_port: u16,
    id: String,
}

fn read_range(range: &str) -> RangeInclusive<usize> {
    let (first, last) = range.split_once('-').unwrap_or((range, range));
    first.parse().unwrap()..=last.parse().unwrap()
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

    fn field_of(&mut self, id: &str, number: usize) -> String {
        let text = ask(&mut self.connection, "CLUSTER NODES");
        let line = text.lines().find(|line| line.starts_with(id));
        let field = line.and_then(|line| line.split(' ').nth(number));
        field.unwrap_or_default().into()
    }

    fn owns(&mut self, id: &str, slot: usize) -> bool {
        let nodes = ask(&mut self.connection, "CLUSTER NODES");
        let line = nodes.lines().find(|line| line.starts_with(id)).unwrap();
        let ranges = line
            .split(' ')
            .skip(8)
            .filter(|range| !range.starts_with('['));
        ranges.map(read_range).any(|range| range.contains(&slot))
    }

    fn time_changes(&mut self) -> Duration {
        let start = Instant::now();
        for _ in 0..CHANGES {
            self.check("CLUSTER SETSLOT 0 STABLE", "+OK");
        }
        start.elapsed()
    }
}

fn create(ranges: [&str; 2]) -> [Member; 2] {
    let mut members = ranges.map(|_| Member::start());
    for (number, (member, range)) in members.iter_mut().zip(ranges).enumerate() {
        member.check(&format!("CLUSTER ADDSLOTSRANGE {range}"), "+OK");
        member.check(&format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1), "+OK");
    }
    let [owner, other] = &mut members;
    let (port, bus_port) = (owner.server.port(), owner.bus_port);
    other.check(&format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}"), "+OK");
    other.wait_for("CLUSTER INFO", "cluster_size:2");
    owner.wait_for("CLUSTER INFO", "cluster_size:2");
    wait_until(|| other.field_of(&owner.id, 6) == "1");
    wait_until(|| owner.field_of(&other.id, 6) == "2");
    members
}

#[test]
fn slots_that_were_deleted_and_added_again_cost_no_time() {
    let [owner, other] = &mut create(["0 16000", "16002 16383"]);
    owner.check("CLUSTER DELSLOTSRANGE 0 16000", "+OK");
    owner.check(&format!("CLUSTER ADDSLOTS {NEW_SLOT}"), "+OK");
    wait_until(|| other.owns(&owner.id, NEW_SLOT));
    owner.check("CLUSTER ADDSLOTSRANGE 0 16000", "+OK");
    owner.check("CLUSTER BUMPEPOCH", "+BUMPED 3");
    wait_until(|| other.field_of(&owner.id, 6) == "3");
    wait_until(|| other.time_changes() < MOST_TIMES * owner.time_changes());
}
