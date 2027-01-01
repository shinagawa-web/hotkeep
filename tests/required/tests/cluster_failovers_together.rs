use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(15);
const FAILOVER_LIMIT: Duration = Duration::from_millis(4500);
const HOLD_LIMIT: Duration = Duration::from_millis(5500);
const STOPPED: Duration = Duration::from_millis(150);
const ROUNDS: usize = 10;
const MOST_FAILURES: usize = 5;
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
}

fn create() -> [[Member; 2]; 3] {
    let mut shards = [(); 3].map(|()| [Member::start(), Member::start()]);
    let place = format!(
        "127.0.0.1 {} {}",
        shards[0][0].server.port(),
        shards[0][0].bus_port
    );
    let ranges = ["0 5460", "5461 10922", "10923 16383"];
    for (number, ([primary, replica], range)) in shards.iter_mut().zip(ranges).enumerate() {
        primary.check(&format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1), "+OK");
        primary.check(&format!("CLUSTER ADDSLOTSRANGE {range}"), "+OK");
        replica.check(&format!("CLUSTER SET-CONFIG-EPOCH {}", number + 4), "+OK");
    }
    for member in shards.iter_mut().flatten().skip(1) {
        member.check(&format!("CLUSTER MEET {place}"), "+OK");
    }
    for member in shards.iter_mut().flatten() {
        member.wait_for_members(6);
        member.wait_for("CLUSTER INFO", "cluster_state:ok");
    }
    for [primary, replica] in &mut shards {
        replica.check(&format!("CLUSTER REPLICATE {}", primary.id), "+OK");
    }
    settle(&mut shards);
    let lines = shards
        .each_ref()
        .map(|[primary, _]| format!("slave {}", primary.id));
    for member in shards.iter_mut().flatten() {
        for line in &lines {
            member.wait_for("CLUSTER NODES", line);
        }
    }
    shards
}

fn settle(shards: &mut [[Member; 2]; 3]) {
    for [_, replica] in shards {
        replica.wait_for("INFO replication", "role:slave");
        replica.wait_for("INFO replication", "master_link_status:up");
    }
}

fn wake_together(shards: &[[Member; 2]; 3]) {
    for [_, replica] in shards {
        replica.server.pause();
    }
    sleep(STOPPED);
    for [_, replica] in shards {
        replica.server.go_on();
    }
}

fn fail_over_together(shards: &mut [[Member; 2]; 3]) -> bool {
    let start = Instant::now();
    for [_, replica] in &mut *shards {
        send(&mut replica.connection, "CLUSTER FAILOVER");
    }
    for [_, replica] in &mut *shards {
        assert_eq!(receive(&mut replica.connection), "+OK");
    }
    let mut are_done = [false; 3];
    while are_done.contains(&false) && start.elapsed() < FAILOVER_LIMIT {
        are_done = shards.each_mut().map(|[_, replica]| replica.is_primary());
        sleep(PAUSE);
    }
    let have_ended = !are_done.contains(&false);
    if !have_ended {
        sleep(HOLD_LIMIT.saturating_sub(start.elapsed()));
    }
    for shard in shards {
        if shard[1].is_primary() {
            shard.reverse();
        }
    }
    have_ended
}

#[test]
fn failovers_by_hand_of_all_shards_at_once_all_end() {
    let mut shards = create();
    let mut failures = 0;
    for number in 1..=ROUNDS {
        wake_together(&shards);
        failures += usize::from(!fail_over_together(&mut shards));
        assert!(
            failures <= MOST_FAILURES,
            "{failures} of {number} rounds failed"
        );
        settle(&mut shards);
    }
}
