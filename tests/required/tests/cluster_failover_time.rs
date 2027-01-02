use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, OwnServer, array, free_port, request, run, start_server, start_server_with,
};

const NAME: &str = "cluster-manual-failover-timeout";
const LONGEST_WAIT: Duration = Duration::from_secs(12);
const PAUSE: Duration = Duration::from_millis(5);
const SOON: Duration = Duration::from_millis(100);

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

    fn start_with(&self, line: &str) -> Connection {
        let mut connection = self.server.connect("write: ");
        send(&mut connection, line);
        connection
    }

    fn holds_writes(&self) -> bool {
        let mut connection = self.start_with("SET a 1");
        connection.receive_for(SOON).0.is_empty()
    }
}

fn create() -> [Member; 3] {
    let mut members = [(); 3].map(|()| Member::start());
    for (number, member) in members.iter_mut().enumerate() {
        let line = format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1);
        member.check(&line, "+OK");
    }
    let [primary, replica, other] = &mut members;
    primary.check("CLUSTER ADDSLOTSRANGE 1 16383", "+OK");
    other.check("CLUSTER ADDSLOTS 0", "+OK");
    for member in [&mut *replica, &mut *other] {
        let (port, bus_port) = (primary.server.port(), primary.bus_port);
        let line = format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}");
        member.check(&line, "+OK");
    }
    for member in [&mut *primary, &mut *replica, &mut *other] {
        member.wait_for_members(3);
        member.wait_for("CLUSTER INFO", "cluster_state:ok");
    }
    replica.check(&format!("CLUSTER REPLICATE {}", primary.id), "+OK");
    replica.wait_for("INFO replication", "master_link_status:up");
    primary.wait_for("CLUSTER NODES", &format!("slave {}", primary.id));
    members
}

fn expect(server: &OwnServer, value: &str) {
    let line = format!("CONFIG GET {NAME}");
    run(&mut server.connect(""), &line, &array(&[NAME, value]));
}

#[test]
fn read_changed_and_written() {
    let server = start_server();
    let mut connection = server.connect("");
    expect(&server, "5000");
    let between = "argument must be between 1 and 2147483647 inclusive";
    let no_number = "argument couldn't be parsed into an integer";
    for (wrong, reason) in [
        ("0", between),
        ("-1", between),
        ("2147483648", between),
        ("1s", no_number),
    ] {
        let start = "-ERR CONFIG SET failed (possibly related to argument";
        let error = format!("{start} '{NAME}') - {reason}\r\n");
        let line = format!("CONFIG SET {NAME} {wrong}");
        run(&mut connection, &line, error.as_bytes());
    }
    run(&mut connection, &format!("CONFIG SET {NAME} 1"), OK);
    expect(&server, "1");
    expect(&start_server_with(&[&format!("--{NAME}"), "7"], &[]), "7");

    let port = free_port().unwrap();
    let file = std::env::temp_dir().join(format!("hotkeep-failover-time-{port}"));
    fs::write(&file, format!("{NAME} 2147483647\n")).unwrap();
    let server = start_server_with(&[file.to_str().unwrap()], &[]);
    expect(&server, "2147483647");
    let mut connection = server.connect("");
    run(&mut connection, &format!("CONFIG SET {NAME} 800"), OK);
    run(&mut connection, "CONFIG REWRITE", OK);
    let text = fs::read_to_string(&file).unwrap();
    fs::remove_file(&file).unwrap();
    let line = format!("{NAME} 800");
    assert_eq!(text.lines().filter(|one| *one == line).count(), 1);
}

#[test]
fn the_primary_holds_the_writes_for_its_own_time() {
    let [mut primary, mut replica, other] = create();
    primary.check(&format!("CONFIG SET {NAME} 1000"), "+OK");
    replica.check(&format!("CONFIG SET {NAME} 60000"), "+OK");
    other.server.pause();
    replica.check("CLUSTER FAILOVER", "+OK");
    wait_until(|| primary.holds_writes());
    replica.server.kill();
    let start = Instant::now();
    let mut waiting = primary.start_with("INCR foo");
    wait_until(|| !waiting.receive_for(SOON).0.is_empty());
    assert!(start.elapsed() < Duration::from_secs(4));
    primary.check("GET foo", "1");
    other.server.go_on();
}

#[test]
fn a_replica_with_little_time_does_not_take_over() {
    let [mut primary, mut replica, other] = create();
    primary.check(&format!("CONFIG SET {NAME} 1000"), "+OK");
    replica.check(&format!("CONFIG SET {NAME} 1000"), "+OK");
    other.server.pause();
    replica.check("CLUSTER FAILOVER", "+OK");
    wait_until(|| primary.holds_writes());
    sleep(Duration::from_millis(2500));
    other.server.go_on();
    primary.check("INCR foo", ":1");
    sleep(Duration::from_secs(1));
    primary.wait_for("INFO replication", "role:master");
    replica.wait_for("INFO replication", "role:slave");
    primary.check("INCR foo", ":2");
}

#[test]
fn a_replica_with_much_time_takes_over_late() {
    let [mut primary, mut replica, other] = create();
    primary.check(&format!("CONFIG SET {NAME} 20000"), "+OK");
    replica.check(&format!("CONFIG SET {NAME} 20000"), "+OK");
    other.server.pause();
    replica.check("CLUSTER FAILOVER", "+OK");
    wait_until(|| primary.holds_writes());
    sleep(Duration::from_secs(6));
    assert!(primary.holds_writes());
    other.server.go_on();
    replica.wait_for("INFO replication", "role:master");
    primary.wait_for("INFO replication", "role:slave");
}
