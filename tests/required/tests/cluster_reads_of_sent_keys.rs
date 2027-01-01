use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(15);
const SLOT: &str = "11562";
const TRY_AGAIN: &str = "-TRYAGAIN Multiple keys request during rehashing of slot";
const HOLD_SIGN: Duration = Duration::from_millis(300);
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
    let length = line.strip_prefix('$');
    let Some(length) = length.filter(|length| *length != "-1") else {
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

    fn give_to(&mut self, target: &mut Member) {
        target.check(
            &format!("CLUSTER SETSLOT {SLOT} IMPORTING {}", self.id),
            "+OK",
        );
        self.check(
            &format!("CLUSTER SETSLOT {SLOT} MIGRATING {}", target.id),
            "+OK",
        );
    }

    fn migrate(&mut self, key: &str, target: &Member) {
        let port = target.server.port();
        self.check(&format!("MIGRATE 127.0.0.1 {port} {key} 0 5000"), "+OK");
    }
}

fn create() -> [[Member; 2]; 2] {
    let mut shards = [(); 2].map(|()| [Member::start(), Member::start()]);
    let [port, bus_port] = [shards[0][0].server.port(), shards[0][0].bus_port];
    for (number, member) in shards.iter_mut().flatten().enumerate() {
        member.check(&format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1), "+OK");
    }
    for ([primary, _], range) in shards.iter_mut().zip(["8192 16383", "0 8191"]) {
        primary.check(&format!("CLUSTER ADDSLOTSRANGE {range}"), "+OK");
    }
    for member in shards.iter_mut().flatten().skip(1) {
        member.check(&format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}"), "+OK");
    }
    for member in shards.iter_mut().flatten() {
        member.wait_for_members(4);
        member.wait_for("CLUSTER INFO", "cluster_state:ok");
    }
    for [primary, replica] in &mut shards {
        replica.check(&format!("CLUSTER REPLICATE {}", primary.id), "+OK");
    }
    let lines = shards
        .each_ref()
        .map(|[primary, _]| format!("slave {}", primary.id));
    for member in shards.iter_mut().flatten() {
        for line in &lines {
            member.wait_for("CLUSTER NODES", line);
        }
    }
    for [_, replica] in &mut shards {
        replica.wait_for("INFO replication", "master_link_status:up");
    }
    shards
}

fn start_move() -> [[Member; 2]; 2] {
    let mut shards = create();
    let [[source, _], [target, _]] = &mut shards;
    source.check("SET {l}sent 1", "+OK");
    source.check("SET {l}kept 2", "+OK");
    source.give_to(target);
    source.migrate("{l}sent", target);
    shards
}

fn is_held(writer: &mut Connection) -> bool {
    writer.send(&request(&[b"SET", b"{l}kept", b"2"]));
    writer.receive_for(HOLD_SIGN).0.is_empty()
}

fn hold_source(source: &mut Member, replica: &mut Member) {
    wait_until(|| {
        replica.check("CLUSTER FAILOVER", "+OK");
        is_held(&mut source.server.connect("writer: "))
    });
}

#[test]
fn a_held_source_still_asks_the_target_for_keys_that_were_sent() {
    let [[mut source, mut replica], [target, _replica]] = start_move();
    let port = target.server.port();
    target.server.pause();
    hold_source(&mut source, &mut replica);
    source.check("GET {l}sent", &format!("-ASK {SLOT} 127.0.0.1:{port}"));
    source.check("GET {l}kept", "2");
    source.check("MGET {l}kept {l}sent", TRY_AGAIN);
    target.server.go_on();
}

#[test]
fn a_replica_of_the_source_asks_the_target_for_keys_that_were_sent() {
    let [[_source, mut replica], [target, _replica]] = start_move();
    let port = target.server.port();
    replica.check("READONLY", "+OK");
    let asked = format!("-ASK {SLOT} 127.0.0.1:{port}");
    wait_until(|| ask(&mut replica.connection, "GET {l}kept") == "2");
    replica.wait_for("GET {l}sent", &asked);
    replica.check("GET {l}kept", "2");
    replica.check("MGET {l}kept {l}sent", TRY_AGAIN);
}
