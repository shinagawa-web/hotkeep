use std::thread::sleep;
use std::time::{Duration, Instant};

use support::{Connection, OK, OwnServer, request, run, set, start_cluster};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const KEYS: usize = 1;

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

fn start_move(connections: &mut [Connection], from: usize, to: usize) {
    let id = ask(&mut connections[to], "CLUSTER MYID");
    let line = format!("CLUSTER MIGRATESLOTS SLOTSRANGE 5061 5061 NODE {id}");
    run(&mut connections[from], &line, OK);
}

const LIMIT: &str = "cluster-slot-migration-log-max-len";

#[test]
fn a_setting_limits_the_list_of_moves() {
    let servers = start_cluster(2);
    let mut connections = connect_all(&servers);
    let shown = support::array(&[LIMIT, "1000"]);
    run(&mut connections[0], &format!("CONFIG GET {LIMIT}"), &shown);
    fill(&mut connections[0]);
    for (from, to) in [(0, 1), (1, 0), (0, 1)] {
        start_move(&mut connections, from, to);
        assert_eq!(
            find(&wait_for_end(&mut connections[from]), "state"),
            "success"
        );
        wait_for(&mut connections[to], "DBSIZE", ":1");
    }
    let newest = wait_for_end(&mut connections[0]);
    assert_eq!(list_moves(&mut connections[0]).len(), 3);
    run(&mut connections[0], &format!("CONFIG SET {LIMIT} 1"), OK);
    let deadline = Instant::now() + LONGEST_WAIT;
    while list_moves(&mut connections[0]).len() > 1 {
        assert!(Instant::now() < deadline, "the list stays long");
        sleep(Duration::from_millis(10));
    }
    let kept = wait_for_end(&mut connections[0]);
    assert_eq!(find(&kept, "name"), find(&newest, "name"));
    assert_eq!(list_moves(&mut connections[1]).len(), 3);
}
