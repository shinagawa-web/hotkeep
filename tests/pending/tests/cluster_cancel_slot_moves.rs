use std::thread::sleep;
use std::time::{Duration, Instant};

use support::{Connection, OK, OwnServer, request, run, set, start_cluster};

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
    assert_eq!(ask(&mut connections[from], &line), "+OK");
}

const NO_MOVES: &[u8] = b"-ERR No migrations ongoing\r\n";

#[test]
fn a_cancelled_move_leaves_all_with_the_source() {
    let servers = start_cluster(2);
    let mut connections = connect_all(&servers);
    run(
        &mut connections[0],
        "CLUSTER CANCELSLOTMIGRATIONS",
        NO_MOVES,
    );
    fill(&mut connections[0]);
    let line = plan_move(&mut connections[1]);
    servers[1].pause();
    run(&mut connections[0], &line, OK);
    run(&mut connections[0], "CLUSTER CANCELSLOTMIGRATIONS", OK);
    let shown = wait_for_end(&mut connections[0]);
    assert_eq!(find(&shown, "state"), "cancelled");
    assert_eq!(find(&shown, "message"), "");
    run(
        &mut connections[0],
        "CLUSTER CANCELSLOTMIGRATIONS",
        NO_MOVES,
    );
    run(&mut connections[0], "SET {bar}0 written", OK);
    servers[1].go_on();
    let moved = format!("-MOVED 5061 127.0.0.1:{}", servers[0].port());
    wait_for(&mut connections[1], "GET {bar}0", &moved);
    wait_for(&mut connections[1], "DBSIZE", ":0");
    let count = format!(":{KEYS}\r\n");
    run(&mut connections[0], "DBSIZE", count.as_bytes());
    start_move(&mut connections, 0, 1);
    assert_eq!(find(&wait_for_end(&mut connections[0]), "state"), "success");
    wait_for(&mut connections[1], "GET {bar}0", "written");
    run(
        &mut connections[0],
        "CLUSTER CANCELSLOTMIGRATIONS",
        NO_MOVES,
    );
    run(
        &mut connections[1],
        "CLUSTER CANCELSLOTMIGRATIONS",
        NO_MOVES,
    );
}

#[test]
fn the_target_drops_the_copy_of_a_cancelled_move() {
    let servers = start_cluster(2);
    let mut connections = connect_all(&servers);
    fill(&mut connections[0]);
    start_move(&mut connections, 0, 1);
    let deadline = Instant::now() + LONGEST_WAIT;
    while list_moves(&mut connections[1]).is_empty() {
        assert!(Instant::now() < deadline, "the move does not begin");
    }
    let reply = ask(&mut connections[0], "CLUSTER CANCELSLOTMIGRATIONS");
    let sent = wait_for_end(&mut connections[0]);
    let taken = wait_for_end(&mut connections[1]);
    let [owner, other] = if reply == "+OK" {
        assert_eq!(find(&sent, "state"), "cancelled");
        assert_eq!(find(&taken, "state"), "failed");
        [0, 1]
    } else {
        assert_eq!(find(&sent, "state"), "success");
        [1, 0]
    };
    let moved = format!("-MOVED 5061 127.0.0.1:{}", servers[owner].port());
    wait_for(&mut connections[other], "DBSIZE", ":0");
    wait_for(&mut connections[other], "SET {bar}new value", &moved);
    wait_for(&mut connections[owner], "SET {bar}new value", "+OK");
    wait_for(&mut connections[owner], "DBSIZE", &format!(":{}", KEYS + 1));
}
