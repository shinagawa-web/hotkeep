use std::io;
use std::net::{Ipv4Addr, TcpListener};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, free_port, request, run, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(12);
const PAUSE: Duration = Duration::from_millis(10);
const KEY_SLOT: u16 = 12182;

struct Asker {
    server: OwnServer,
    connection: Connection,
    bus_port: u16,
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&length[1..]).unwrap().trim_end();
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap().trim_end().into()
}

fn start() -> Asker {
    let bus_port = free_port().unwrap();
    let port = bus_port.to_string();
    let mut arguments = vec!["--cluster-enabled", "yes", "--cluster-port", &port];
    arguments.extend(["--cluster-node-timeout", "3000"]);
    let server = start_server_with(&arguments, &[]);
    let connection = server.connect("");
    Asker {
        server,
        connection,
        bus_port,
    }
}

fn start_silent() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            thread::spawn(move || io::copy(&mut stream, &mut io::sink()));
        }
    });
    port
}

fn wait_until(connection: &mut Connection, is_reached: impl Fn(&str) -> bool) {
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        let nodes = ask(connection, "CLUSTER NODES");
        if is_reached(&nodes) {
            return;
        }
        assert!(Instant::now() < deadline, "{nodes}");
        sleep(PAUSE);
    }
}

fn is_over(nodes: &str, count: usize) -> bool {
    nodes.lines().count() == count && !nodes.contains(" handshake ")
}

fn own_slots(connection: &mut Connection) {
    run(connection, "CLUSTER ADDSLOTSRANGE 0 16383", OK);
    let deadline = Instant::now() + LONGEST_WAIT;
    while !ask(connection, "CLUSTER INFO").contains("cluster_state:ok") {
        assert!(Instant::now() < deadline, "the cluster stays down");
        sleep(PAUSE);
    }
}

fn meet(connection: &mut Connection, port: u16, bus_port: u16) -> String {
    let line = format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}");
    run(connection, &line, OK);
    let nodes = ask(connection, "CLUSTER NODES");
    let met = nodes.lines().find(|line| line.contains(" handshake "));
    let id = met.expect("no meeting is shown").split(' ').next().unwrap();
    id.into()
}

fn meet_silent(connection: &mut Connection) -> (String, u16) {
    let port = start_silent();
    (meet(connection, port, port), port)
}

#[test]
fn a_meeting_has_no_replicas() {
    let mut asker = start();
    let (id, _) = meet_silent(&mut asker.connection);
    let line = format!("CLUSTER REPLICAS {id}");
    run(&mut asker.connection, &line, b"*0\r\n");
    wait_until(&mut asker.connection, |nodes| is_over(nodes, 1));
    let error = format!("-ERR Unknown node {id}\r\n");
    run(&mut asker.connection, &line, error.as_bytes());
}

#[test]
fn a_meeting_that_is_forgotten_ends() {
    let mut asker = start();
    let connection = &mut asker.connection;
    let (id, _) = meet_silent(connection);
    run(connection, &format!("CLUSTER SETSLOT 5 IMPORTING {id}"), OK);
    for _ in 0..2 {
        run(connection, &format!("CLUSTER FORGET {id}"), OK);
    }
    let nodes = ask(connection, "CLUSTER NODES");
    assert!(is_over(&nodes, 1) && !nodes.contains('['), "{nodes}");
}

#[test]
fn a_meeting_that_is_followed_is_a_primary() {
    let mut asker = start();
    let connection = &mut asker.connection;
    let (id, _) = meet_silent(connection);
    run(connection, &format!("CLUSTER REPLICATE {id}"), OK);
    let error = b"-ERR Can't forget my master!\r\n";
    run(connection, &format!("CLUSTER FORGET {id}"), error);
    let error = b"-ERR Please use SETSLOT only with masters.\r\n";
    let line = format!("CLUSTER SETSLOT 5 IMPORTING {id}");
    run(connection, &line, error);
}

#[test]
fn slots_of_a_meeting_that_fails_have_no_owner() {
    let mut asker = start();
    let connection = &mut asker.connection;
    own_slots(connection);
    let (id, port) = meet_silent(connection);
    let line = format!("CLUSTER SETSLOT 7 MIGRATING {id}");
    run(connection, &line, OK);
    let line = format!("CLUSTER SETSLOT {KEY_SLOT} NODE {id}");
    run(connection, &line, OK);
    let moved = format!("-MOVED {KEY_SLOT} 127.0.0.1:{port}\r\n");
    run(connection, "GET foo", moved.as_bytes());
    let nodes = ask(connection, "CLUSTER NODES");
    assert!(nodes.contains(&format!(" [7->-{id}]")), "{nodes}");
    let mut lines = nodes.lines();
    let met = lines.find(|line| line.starts_with(&id)).unwrap();
    assert!(met.ends_with(&format!(" {KEY_SLOT}")), "{nodes}");
    let text = ask(connection, "CLUSTER INFO");
    for line in ["state:ok", "slots_assigned:16384", "size:1"] {
        assert!(text.contains(&format!("cluster_{line}\r\n")), "{text}");
    }
    wait_until(connection, |nodes| is_over(nodes, 1));
    let nodes = ask(connection, "CLUSTER NODES");
    assert!(nodes.ends_with(" 0-12181 12183-16383"), "{nodes}");
}

#[test]
fn slots_of_a_meeting_go_to_the_server_that_answers() {
    let (mut asker, mut met) = (start(), start());
    let connection = &mut asker.connection;
    own_slots(connection);
    let name = ask(&mut met.connection, "CLUSTER MYID");
    met.server.pause();
    let port = met.server.port();
    let id = meet(connection, port, met.bus_port);
    let line = format!("CLUSTER SETSLOT {KEY_SLOT} MIGRATING {id}");
    run(connection, &line, OK);
    run(connection, &format!("CLUSTER SETSLOT 7 NODE {id}"), OK);
    let asked = format!("-ASK {KEY_SLOT} 127.0.0.1:{port}\r\n");
    run(connection, "GET foo", asked.as_bytes());
    met.server.go_on();
    wait_until(connection, |nodes| is_over(nodes, 2));
    let nodes = ask(connection, "CLUSTER NODES");
    let open = format!("[{KEY_SLOT}->-{name}]");
    assert!(nodes.contains(&open), "{nodes}");
    let mut lines = nodes.lines();
    let line = lines.find(|line| line.starts_with(&name)).unwrap();
    assert!(line.ends_with(" connected 7"), "{nodes}");
}

#[test]
fn a_slot_of_a_meeting_is_in_the_map() {
    let mut asker = start();
    let connection = &mut asker.connection;
    let (id, port) = meet_silent(connection);
    run(connection, &format!("CLUSTER SETSLOT 7 NODE {id}"), OK);
    let map = format!(
        "*1\r\n*3\r\n:7\r\n:7\r\n*4\r\n$9\r\n127.0.0.1\r\n:{port}\r\n$40\r\n{id}\r\n*0\r\n"
    );
    run(connection, "CLUSTER SLOTS", map.as_bytes());
    let text = ask(connection, "CLUSTER INFO");
    for line in ["slots_assigned:1", "size:0"] {
        assert!(text.contains(&format!("cluster_{line}\r\n")), "{text}");
    }
}

#[test]
fn only_a_server_that_listens_is_connected() {
    let mut asker = start();
    let connection = &mut asker.connection;
    let port = free_port().unwrap();
    let missing = meet(connection, port, port);
    let silent = start_silent();
    run(
        connection,
        &format!("CLUSTER MEET 127.0.0.1 {silent} {silent}"),
        OK,
    );
    let place = format!("127.0.0.1:{silent}@");
    wait_until(connection, |nodes| {
        let is_open = |line: &str| line.contains(" handshake - 0 0 0 connected");
        let line = nodes.lines().find(|line| line.starts_with(&missing));
        assert!(line.is_none_or(|line| !is_open(line)), "{nodes}");
        let mut lines = nodes.lines();
        lines.any(|line| line.contains(&place) && is_open(line))
    });
}

#[test]
fn a_server_that_is_met_shows_the_meeting() {
    let (mut asker, mut met) = (start(), start());
    met.server.pause();
    meet(&mut asker.connection, met.server.port(), met.bus_port);
    sleep(Duration::from_millis(500));
    asker.server.pause();
    met.server.go_on();
    let place = format!(" 127.0.0.1:{}@{}", asker.server.port(), asker.bus_port);
    wait_until(&mut met.connection, |nodes| {
        let mut lines = nodes.lines();
        lines.any(|line| line.contains(&place) && line.contains(" handshake - "))
    });
    let text = ask(&mut met.connection, "CLUSTER INFO");
    assert!(text.contains("cluster_known_nodes:2\r\n"), "{text}");
    let mut other = met.server.connect("other: ");
    other.send(&request(&[b"CLUSTER", b"SHARDS"]));
    assert_eq!(other.receive_exactly(4), b"*1\r\n");
    asker.server.go_on();
    wait_until(&mut met.connection, |nodes| is_over(nodes, 2));
}
