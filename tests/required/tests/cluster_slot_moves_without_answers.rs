use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};

use support::{Connection, OK, OwnServer, request, run, start_cluster};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const MOVES: u64 = 40;
const CLOSES: usize = 20;
const LIMIT: &str = "cluster-slot-migration-log-max-len";
const ENDED: &str = "-ERR This move has ended";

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

fn connect_all(servers: &[OwnServer]) -> Vec<Connection> {
    let connect = |server: &OwnServer| server.connect(&format!("server {}: ", server.port()));
    servers.iter().map(connect).collect()
}

fn start_move(connections: &mut [Connection], from: usize, to: usize) {
    let deadline = Instant::now() + LONGEST_WAIT;
    let id = ask(&mut connections[to], "CLUSTER MYID");
    let line = format!("CLUSTER MIGRATESLOTS SLOTSRANGE 5061 5061 NODE {id}");
    while ask(&mut connections[from], &line) != "+OK" {
        assert!(Instant::now() < deadline, "the move does not start");
        sleep(Duration::from_millis(10));
    }
}

fn is_valkey(connection: &mut Connection) -> bool {
    ask(connection, "INFO server").contains("server_name:valkey")
}

fn find_state(connection: &mut Connection) -> String {
    let moves = list_moves(connection);
    moves
        .first()
        .map_or(String::new(), |shown| find(shown, "state").into())
}

fn count_clients(connection: &mut Connection) -> usize {
    let info = ask(connection, "INFO clients");
    let mut lines = info.lines();
    let count = lines.find_map(|line| line.strip_prefix("connected_clients:"));
    count.unwrap().parse().unwrap()
}

#[test]
fn a_target_says_again_that_it_took_the_slots() {
    let servers = start_cluster(2);
    let mut connections = connect_all(&servers);
    if is_valkey(&mut connections[0]) {
        return;
    }
    let source = ask(&mut connections[0], "CLUSTER MYID");
    let target = &mut connections[1];
    let words = |step: &str, name: &str| {
        format!("CLUSTER SYNCSLOTS HOTKEEP.{step} {name} {source} 5061 5061")
    };
    assert_eq!(ask(target, &words("TAKE", "unknown")), ENDED);
    for wrong in ["UNKNOWN", "HOTKEEP.TAKE name source 5061"] {
        let line = format!("CLUSTER SYNCSLOTS {wrong}");
        run(target, &line, b"-ERR syntax error\r\n");
    }
    run(target, &words("START", "first"), OK);
    for _ in 0..3 {
        run(target, &words("TAKE", "first"), OK);
    }
    run(target, &format!("CONFIG SET {LIMIT} 0"), OK);
    assert!(list_moves(target).is_empty());
    run(target, &words("TAKE", "first"), OK);
    run(target, "SET {bar}0 written", OK);
    run(target, &words("TAKE", "first"), OK);
    run(target, "GET {bar}0", b"$7\r\nwritten\r\n");
}

#[test]
fn a_move_fails_when_the_source_loses_the_slots() {
    let servers = start_cluster(2);
    let mut connections = connect_all(&servers);
    if is_valkey(&mut connections[0]) {
        return;
    }
    let source = ask(&mut connections[0], "CLUSTER MYID");
    let target = &mut connections[1];
    let id = ask(target, "CLUSTER MYID");
    let start = format!("CLUSTER SYNCSLOTS HOTKEEP.START late {source} 5061 5061");
    run(target, &start, OK);
    run(target, &format!("CLUSTER SETSLOT 5061 NODE {id}"), OK);
    let take = format!("CLUSTER SYNCSLOTS HOTKEEP.TAKE late {source} 5061 5061");
    assert_eq!(ask(target, &take), ENDED);
    assert_eq!(find_state(target), "failed");
}

fn limit_clients(connection: &mut Connection, limit: usize) {
    run(connection, &format!("CONFIG SET maxclients {limit}"), OK);
}

fn move_without_answers(connections: &mut [Connection], from: usize, to: usize) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while find_state(&mut connections[from]) != "taking" {
        assert!(Instant::now() < deadline, "the source does not ask");
        if ask(&mut connections[from], "GET {bar}0").starts_with("-MOVED") {
            limit_clients(&mut connections[to], 10_000);
            start_move(connections, to, from);
            wait_for_end(&mut connections[to]);
        }
        let limit = count_clients(&mut connections[to]) + 1;
        limit_clients(&mut connections[to], limit);
        start_move(connections, from, to);
        sleep(Duration::from_millis(300));
    }
}

#[test]
fn a_source_hears_from_others_that_its_slots_were_taken() {
    let servers = start_cluster(2);
    let mut connections = connect_all(&servers);
    if is_valkey(&mut connections[0]) {
        return;
    }
    run(&mut connections[0], "SET {bar}0 before", OK);
    start_move(&mut connections, 0, 1);
    assert_eq!(find(&wait_for_end(&mut connections[0]), "state"), "success");
    move_without_answers(&mut connections, 1, 0);
    let source = ask(&mut connections[1], "CLUSTER MYID");
    let newest = list_moves(&mut connections[1]).remove(0);
    let name = find(&newest, "name");
    let take = format!("CLUSTER SYNCSLOTS HOTKEEP.TAKE {name} {source} 5061 5061");
    run(&mut connections[0], &take, OK);
    run(&mut connections[0], "SET {bar}0 after", OK);
    assert_eq!(find(&wait_for_end(&mut connections[1]), "state"), "success");
    sleep(Duration::from_millis(500));
    expect_one_owner(&mut connections, "after");
}

#[test]
fn a_source_asks_again_until_the_target_answers() {
    let servers = start_cluster(2);
    let mut connections = connect_all(&servers);
    if is_valkey(&mut connections[0]) {
        return;
    }
    run(&mut connections[0], "SET {bar}0 before", OK);
    move_without_answers(&mut connections, 0, 1);
    let mut writer = servers[0].connect("writer: ");
    writer.send(&request(&[b"SET", b"{bar}0", b"after"]));
    let (received, _) = writer.receive_for(Duration::from_millis(300));
    assert!(received.is_empty(), "a held slot takes a write");
    run(&mut connections[1], "CONFIG SET maxclients 10000", OK);
    assert_eq!(find(&wait_for_end(&mut connections[0]), "state"), "success");
    let moved = format!("-MOVED 5061 127.0.0.1:{}", servers[1].port());
    assert_eq!(read_line(&mut writer), moved);
    run(&mut connections[1], "GET {bar}0", b"$6\r\nbefore\r\n");
}

fn count_writes(connection: &mut Connection, has_ended: &AtomicBool) -> usize {
    let deadline = Instant::now() + 2 * LONGEST_WAIT;
    let mut count = 0;
    while !has_ended.load(Relaxed) && Instant::now() < deadline {
        count += usize::from(ask(connection, "INCR {bar}0").starts_with(':'));
    }
    count
}

fn plan_to_close(connections: [&mut Connection; 2]) -> String {
    let ids = connections.map(|connection| ask(connection, "CLIENT ID")[1..].to_string());
    format!("CLIENT KILL TYPE normal NOT-ID {}", ids.join(" "))
}

fn move_and_close(connections: &mut [Connection], from: usize, close: &str, pause: u64) -> bool {
    let deadline = Instant::now() + LONGEST_WAIT;
    start_move(connections, from, 1 - from);
    while find_state(&mut connections[from]) == "replicating" {
        assert!(Instant::now() < deadline, "the move does not end");
    }
    sleep(Duration::from_micros(pause));
    for _ in 0..CLOSES {
        ask(&mut connections[1 - from], close);
    }
    find(&wait_for_end(&mut connections[from]), "state") == "success"
}

fn move_to_and_fro(connections: &mut [Connection], closes: &[String]) {
    let (mut from, mut moved) = (0, 0);
    for number in 0..MOVES {
        let pause = 200 * (number % 8);
        if move_and_close(connections, from, &closes[1 - from], pause) {
            (from, moved) = (1 - from, moved + 1);
        }
    }
    assert!(moved > 0, "no move succeeds");
}

fn expect_one_owner(connections: &mut [Connection], value: &str) {
    let answers = connections.iter_mut();
    let answers = answers.map(|connection| ask(connection, "GET {bar}0"));
    let (moved, served): (Vec<_>, Vec<_>) = answers.partition(|text| text.starts_with("-MOVED"));
    assert_eq!((moved.len(), served), (1, vec![value.to_string()]));
}

#[test]
fn no_write_is_lost_with_the_answer_of_the_target() {
    let servers = start_cluster(2);
    let mut connections = connect_all(&servers);
    if is_valkey(&mut connections[0]) {
        return;
    }
    let mut writers = connect_all(&servers);
    let pairs = connections.iter_mut().zip(&mut writers);
    let closes: Vec<_> = pairs
        .map(|(one, other)| plan_to_close([one, other]))
        .collect();
    let has_ended = &AtomicBool::new(false);
    let written: usize = scope(|scope| {
        let writers = writers.iter_mut();
        let writers = writers.map(|writer| scope.spawn(move || count_writes(writer, has_ended)));
        let writers: Vec<_> = writers.collect();
        move_to_and_fro(&mut connections, &closes);
        has_ended.store(true, Relaxed);
        let counts = writers.into_iter().map(|writer| writer.join().unwrap());
        counts.sum()
    });
    expect_one_owner(&mut connections, &written.to_string());
}
