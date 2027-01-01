use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(15);
const PAUSE: Duration = Duration::from_millis(5);
const TIME_TO_GIVE_UP: Duration = Duration::from_secs(4);
const RANGES: [&str; 3] = ["0 5460", "5461 10922", "10923 16383"];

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

    fn owner_of(&mut self, slot: usize) -> String {
        let text = ask(&mut self.connection, "CLUSTER NODES");
        let owns = |range: &str| {
            let (first, last) = range.split_once('-').unwrap_or((range, range));
            let ends = [first, last].map(str::parse::<usize>);
            matches!(ends, [Ok(first), Ok(last)] if (first..=last).contains(&slot))
        };
        let line = text.lines().find(|line| line.split(' ').skip(8).any(owns));
        line.map_or(String::new(), |line| line[..40].into())
    }
}

fn create() -> [Member; 3] {
    let mut members = [(); 3].map(|()| Member::start());
    let [port, bus_port] = [members[0].server.port(), members[0].bus_port];
    for (number, (member, range)) in members.iter_mut().zip(RANGES).enumerate() {
        member.check(&format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1), "+OK");
        member.check(&format!("CLUSTER ADDSLOTSRANGE {range}"), "+OK");
    }
    for member in &mut members[1..] {
        member.check(&format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}"), "+OK");
    }
    for member in &mut members {
        member.wait_for_members(3);
        member.wait_for("CLUSTER INFO", "cluster_state:ok");
    }
    members
}

#[test]
fn a_slot_given_to_a_server_that_does_not_take_it_keeps_an_owner() {
    let mut members = create();
    let line = format!("CLUSTER SETSLOT 7 NODE {}", members[1].id);
    members[0].check(&line, "+OK");
    sleep(TIME_TO_GIVE_UP);
    for member in &mut members {
        assert_ne!(member.owner_of(7), "");
        member.check("CLUSTER COUNTKEYSINSLOT 7", ":0");
    }
}

#[test]
fn a_server_that_owns_a_slot_already_can_take_it_again() {
    let mut members = create();
    let [giver, taker] = [members[0].id.clone(), members[1].id.clone()];
    for _ in 0..2 {
        let line = format!("CLUSTER SETSLOT 7 IMPORTING {giver}");
        ask(&mut members[1].connection, &line);
        let line = format!("CLUSTER SETSLOT 7 NODE {taker}");
        members[1].check(&line, "+OK");
    }
    let line = format!("CLUSTER SETSLOT 7 IMPORTING {giver}");
    let error = "-ERR I'm already the owner of hash slot 7";
    members[1].check(&line, error);
    members[0].check(&format!("CLUSTER SETSLOT 7 NODE {taker}"), "+OK");
    for member in &mut members {
        wait_until(|| member.owner_of(7) == taker);
    }
}
