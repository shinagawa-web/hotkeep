use std::thread::sleep;
use std::time::{Duration, Instant};

use support::{
    Connection, OK, OwnServer, request, run, set, start_cluster, start_cluster_with_replicas,
};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const KEYS: usize = 32;

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn read_text(connection: &mut Connection) -> String {
    let head = read_line(connection);
    match head.strip_prefix('$') {
        Some(length) if length != "-1" => {
            let bytes = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
            String::from_utf8(bytes).unwrap().trim_end().into()
        }
        _ => head,
    }
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    read_text(connection)
}

fn list_moves(connection: &mut Connection) -> Vec<Vec<String>> {
    let count = ask(connection, "CLUSTER GETSLOTMIGRATIONS");
    let count: usize = count[1..].parse().unwrap();
    let moves = (0..count).map(|_| {
        assert_eq!(read_line(connection), "*24");
        (0..24).map(|_| read_text(connection)).collect()
    });
    moves.collect()
}

fn find<'a>(shown: &'a [String], name: &str) -> &'a str {
    let place = shown.iter().position(|text| text == name).unwrap();
    &shown[place + 1]
}

fn wait_for_end(connection: &mut Connection) -> Vec<String> {
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        let newest = list_moves(connection).into_iter().next();
        let is_over = |shown: &Vec<String>| {
            ["success", "failed", "cancelled"].contains(&find(shown, "state"))
        };
        if let Some(shown) = newest.filter(is_over) {
            return shown;
        }
        assert!(Instant::now() < deadline, "the move does not end");
        sleep(Duration::from_millis(10));
    }
}

fn wait_for(connection: &mut Connection, line: &str, reply: &str) {
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        let received = ask(connection, line);
        if received == reply {
            return;
        }
        let late = format!("{line} gives {received}, not {reply}");
        assert!(Instant::now() < deadline, "{late}");
        sleep(Duration::from_millis(10));
    }
}

fn connect_all(servers: &[OwnServer]) -> Vec<Connection> {
    let connect = |server: &OwnServer| server.connect(&format!("server {}: ", server.port()));
    servers.iter().map(connect).collect()
}

fn fill(connection: &mut Connection) {
    let value = vec![b'x'; 1 << 20];
    for number in 0..KEYS {
        set(connection, format!("{{bar}}{number}").as_bytes(), &value);
    }
}

fn plan_move(target: &mut Connection) -> String {
    let id = ask(target, "CLUSTER MYID");
    format!("CLUSTER MIGRATESLOTS SLOTSRANGE 5061 5061 NODE {id}")
}

fn start_move(connections: &mut [Connection], from: usize, to: usize) {
    let line = plan_move(&mut connections[to]);
    run(&mut connections[from], &line, OK);
}

fn expect_all_keys(connection: &mut Connection) {
    wait_for(
        connection,
        "CLUSTER COUNTKEYSINSLOT 5061",
        &format!(":{KEYS}"),
    );
    let length = format!(":{}", 1 << 20);
    for number in 0..KEYS {
        assert_eq!(ask(connection, &format!("STRLEN {{bar}}{number}")), length);
    }
}

fn wait_for_no_move(connection: &mut Connection) {
    let deadline = Instant::now() + LONGEST_WAIT;
    let has_ended = |shown: &Vec<String>| ["failed", "cancelled"].contains(&find(shown, "state"));
    while !list_moves(connection).iter().all(has_ended) {
        assert!(Instant::now() < deadline, "the move does not end");
        sleep(Duration::from_millis(10));
    }
}

#[test]
fn slots_move_between_servers_with_a_password() {
    let servers = start_cluster(2);
    let mut connections = connect_all(&servers);
    for connection in &mut connections {
        run(connection, "CONFIG SET primaryauth secret", OK);
        run(connection, "CONFIG SET requirepass secret", OK);
    }
    fill(&mut connections[0]);
    start_move(&mut connections, 0, 1);
    for connection in &mut connections {
        assert_eq!(find(&wait_for_end(connection), "state"), "success");
    }
    expect_all_keys(&mut connections[1]);
    wait_for(&mut connections[0], "DBSIZE", ":0");
}

#[test]
fn a_replica_of_the_target_gets_the_keys() {
    let servers = start_cluster_with_replicas(2, &[1]);
    let mut connections = connect_all(&servers);
    fill(&mut connections[0]);
    start_move(&mut connections, 0, 1);
    assert_eq!(find(&wait_for_end(&mut connections[0]), "state"), "success");
    wait_for(&mut connections[1], "SET {bar}new value", "+OK");
    run(&mut connections[2], "READONLY", OK);
    wait_for(&mut connections[2], "GET {bar}new", "value");
    wait_for(
        &mut connections[2],
        "DEL {bar}new",
        &format!("-MOVED 5061 127.0.0.1:{}", servers[1].port()),
    );
    run(&mut connections[1], "DEL {bar}new", b":1\r\n");
    wait_for(&mut connections[2], "DBSIZE", &format!(":{KEYS}"));
    expect_all_keys(&mut connections[2]);
}

#[test]
fn a_replica_of_the_source_loses_the_keys() {
    let servers = start_cluster_with_replicas(2, &[0]);
    let mut connections = connect_all(&servers);
    fill(&mut connections[0]);
    run(&mut connections[0], "SET {b}stays value", OK);
    wait_for(&mut connections[2], "DBSIZE", &format!(":{}", KEYS + 1));
    start_move(&mut connections, 0, 1);
    assert_eq!(find(&wait_for_end(&mut connections[0]), "state"), "success");
    expect_all_keys(&mut connections[1]);
    wait_for(&mut connections[0], "DBSIZE", ":1");
    wait_for(&mut connections[2], "DBSIZE", ":1");
}

#[test]
fn a_failover_of_the_source_ends_its_move() {
    let servers = start_cluster_with_replicas(2, &[0]);
    let mut connections = connect_all(&servers);
    fill(&mut connections[0]);
    wait_for(&mut connections[2], "DBSIZE", &format!(":{KEYS}"));
    let line = plan_move(&mut connections[1]);
    servers[1].pause();
    run(&mut connections[0], &line, OK);
    run(&mut connections[2], "CLUSTER FAILOVER TAKEOVER", OK);
    let moved = format!("-MOVED 5061 127.0.0.1:{}", servers[2].port());
    wait_for(&mut connections[0], "SET {bar}new old", &moved);
    servers[1].go_on();
    wait_for_no_move(&mut connections[0]);
    wait_for(&mut connections[1], "SET {bar}new old", &moved);
    wait_for(&mut connections[1], "DBSIZE", ":0");
    run(&mut connections[2], "SET {bar}0 written", OK);
    run(&mut connections[2], "GET {bar}0", b"$7\r\nwritten\r\n");
    wait_for(
        &mut connections[2],
        "CLUSTER COUNTKEYSINSLOT 5061",
        &format!(":{KEYS}"),
    );
    start_move(&mut connections, 2, 1);
    assert_eq!(find(&wait_for_end(&mut connections[2]), "state"), "success");
    wait_for(&mut connections[1], "GET {bar}0", "written");
    wait_for(&mut connections[1], "DBSIZE", &format!(":{KEYS}"));
}

#[test]
fn a_slot_that_moves_cannot_be_given_by_hand() {
    let servers = start_cluster(2);
    let mut connections = connect_all(&servers);
    let id = ask(&mut connections[1], "CLUSTER MYID");
    fill(&mut connections[0]);
    let line = plan_move(&mut connections[1]);
    servers[1].pause();
    run(&mut connections[0], &line, OK);
    let first = &mut connections[0];
    for end in ["MIGRATING", "NODE"].map(|word| format!("{word} {id}")) {
        let by_hand = format!("CLUSTER SETSLOT 5061 {end}");
        run(first, &by_hand, b"-ERR Slot export in progress.\r\n");
    }
    run(
        first,
        "CLUSTER SETSLOT 5061 STABLE",
        b"-ERR Slot export in progress.\r\n",
    );
    run(first, "SET {bar}0 written", OK);
    servers[1].go_on();
    assert_eq!(find(&wait_for_end(first), "state"), "success");
    wait_for(&mut connections[1], "GET {bar}0", "written");
    wait_for(&mut connections[1], "DBSIZE", &format!(":{KEYS}"));
}
