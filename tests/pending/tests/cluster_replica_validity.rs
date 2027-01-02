use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, OwnServer, array, free_port, request, run, start_server, start_server_with,
};

const NAMES: [&str; 2] = [
    "cluster-replica-validity-factor",
    "cluster-slave-validity-factor",
];
const LONGEST_WAIT: Duration = Duration::from_secs(12);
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
        arguments.extend(["--cluster-node-timeout", "1000"]);
        arguments.extend(["--repl-ping-replica-period", "1"]);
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
}

fn create() -> [Member; 4] {
    let mut members = [(); 4].map(|()| Member::start());
    for (number, member) in members.iter_mut().enumerate() {
        let line = format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1);
        member.check(&line, "+OK");
    }
    let [primary, replica, other, last] = &mut members;
    primary.check("CLUSTER ADDSLOTSRANGE 2 16383", "+OK");
    other.check("CLUSTER ADDSLOTS 0", "+OK");
    last.check("CLUSTER ADDSLOTS 1", "+OK");
    for member in [&mut *replica, &mut *other, &mut *last] {
        let (port, bus_port) = (primary.server.port(), primary.bus_port);
        let line = format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}");
        member.check(&line, "+OK");
    }
    for member in [&mut *primary, &mut *replica, &mut *other, &mut *last] {
        member.wait_for_members(4);
        member.wait_for("CLUSTER INFO", "cluster_state:ok");
    }
    replica.check(&format!("CLUSTER REPLICATE {}", primary.id), "+OK");
    replica.wait_for("INFO replication", "master_link_status:up");
    primary.wait_for("CLUSTER NODES", &format!("slave {}", primary.id));
    members
}

fn expect(server: &OwnServer, value: &str) {
    for name in NAMES {
        let line = format!("CONFIG GET {name}");
        run(&mut server.connect(""), &line, &array(&[name, value]));
    }
}

#[test]
fn read_changed_and_written() {
    let server = start_server();
    let mut connection = server.connect("");
    expect(&server, "10");
    let between = "argument must be between 0 and 2147483647 inclusive";
    let no_number = "argument couldn't be parsed into an integer";
    for (wrong, reason) in [("-1", between), ("2147483648", between), ("yes", no_number)] {
        for name in NAMES {
            let start = "-ERR CONFIG SET failed (possibly related to argument";
            let error = format!("{start} '{name}') - {reason}\r\n");
            let line = format!("CONFIG SET {name} {wrong}");
            run(&mut connection, &line, error.as_bytes());
        }
    }
    for (name, value) in NAMES.into_iter().zip(["0", "2147483647"]) {
        run(&mut connection, &format!("CONFIG SET {name} {value}"), OK);
        expect(&server, value);
        expect(&start_server_with(&[&format!("--{name}"), "7"], &[]), "7");
    }

    let port = free_port().unwrap();
    let file = std::env::temp_dir().join(format!("hotkeep-validity-{port}"));
    fs::write(&file, format!("{} 3\n", NAMES[1])).unwrap();
    let server = start_server_with(&[file.to_str().unwrap()], &[]);
    expect(&server, "3");
    let mut connection = server.connect("");
    run(&mut connection, &format!("CONFIG SET {} 4", NAMES[0]), OK);
    run(&mut connection, "CONFIG REWRITE", OK);
    let text = fs::read_to_string(&file).unwrap();
    fs::remove_file(&file).unwrap();
    assert_eq!(text.matches("validity-factor 4\n").count(), 1, "{text}");
    assert!(!text.contains("validity-factor 3"), "{text}");
}

#[test]
fn a_replica_with_old_data_takes_over_only_without_a_factor() {
    let [primary, mut replica, other, last] = create();
    replica.check(&format!("CONFIG SET {} 1", NAMES[0]), "+OK");
    let all = [&primary, &other, &last];
    all.iter().for_each(|member| member.server.pause());
    sleep(Duration::from_secs(4));
    other.server.go_on();
    last.server.go_on();
    sleep(Duration::from_secs(4));
    replica.wait_for("CLUSTER NODES", "master,fail ");
    replica.wait_for("INFO replication", "role:slave");
    replica.check(&format!("CONFIG SET {} 0", NAMES[1]), "+OK");
    replica.wait_for("INFO replication", "role:master");
    primary.server.go_on();
}

#[test]
fn a_replica_with_data_that_is_not_too_old_takes_over() {
    let [primary, mut replica, other, last] = create();
    let all = [&primary, &other, &last];
    all.iter().for_each(|member| member.server.pause());
    sleep(Duration::from_secs(4));
    other.server.go_on();
    last.server.go_on();
    replica.wait_for("INFO replication", "role:master");
    primary.server.go_on();
}
