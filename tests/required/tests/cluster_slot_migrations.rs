use std::thread::sleep;
use std::time::{Duration, Instant};

use support::{Connection, OK, OwnServer, exchange, request, run, set, start_cluster};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const KEYS: usize = 3000;
const LARGE: usize = 1 << 20;

struct Pair {
    servers: Vec<OwnServer>,
    first: Connection,
    second: Connection,
    ids: [String; 2],
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    read_line(connection)
}

fn read_text(connection: &mut Connection) -> String {
    let head = read_line(connection);
    match head.strip_prefix('$') {
        Some(length) => {
            let bytes = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
            String::from_utf8(bytes).unwrap().trim_end().into()
        }
        None => head,
    }
}

fn find_id(connection: &mut Connection) -> String {
    connection.send(&request(&[b"CLUSTER", b"MYID"]));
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
        let newest = list_moves(connection).swap_remove(0);
        if ["success", "failed", "cancelled"].contains(&find(&newest, "state")) {
            return newest;
        }
        assert!(Instant::now() < deadline, "the move does not end");
        sleep(Duration::from_millis(10));
    }
}

fn wait_for(connection: &mut Connection, line: &str, reply: &str) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while ask(connection, line) != reply {
        assert!(Instant::now() < deadline, "{line} does not give {reply}");
        sleep(Duration::from_millis(10));
    }
}

fn start() -> Pair {
    let servers = start_cluster(2);
    let [mut first, mut second] = [0, 1].map(|number| servers[number].connect("server: "));
    let ids = [&mut first, &mut second].map(find_id);
    Pair {
        servers,
        first,
        second,
        ids,
    }
}

impl Pair {
    fn fill(&mut self) {
        let value = vec![b'x'; LARGE];
        for number in 0..64 {
            set(
                &mut self.first,
                format!("{{bar}}{number}").as_bytes(),
                &value,
            );
        }
    }

    fn start_move(&mut self, slots: &str) {
        let line = format!(
            "CLUSTER MIGRATESLOTS SLOTSRANGE {slots} NODE {}",
            self.ids[1]
        );
        run(&mut self.first, &line, OK);
    }

    fn moved(&self, slot: usize) -> String {
        format!("-MOVED {slot} 127.0.0.1:{}", self.servers[1].port())
    }
}

#[test]
fn slots_move_with_all_kinds_of_keys() {
    let mut pair = start();
    let first = &mut pair.first;
    run(first, "SET {bar}text value", OK);
    run(first, "SET {bar}ends value EX 1000", OK);
    run(first, "RPUSH {bar}list a b c", b":3\r\n");
    run(first, "HSET {bar}hash name value", b":1\r\n");
    run(first, "ZADD {bar}scores 1 a 2 b", b":2\r\n");
    run(first, "XADD {bar}stream 1-1 name value", b"$3\r\n1-1\r\n");
    run(first, "SET {b}stays value", OK);
    pair.start_move("5061 5061 5 6");
    let sent = wait_for_end(&mut pair.first);
    let taken = wait_for_end(&mut pair.second);
    for (shown, operation) in [(&sent, "EXPORT"), (&taken, "IMPORT")] {
        assert_eq!(find(shown, "operation"), operation);
        assert_eq!(find(shown, "state"), "success");
        assert_eq!(find(shown, "message"), "");
        assert_eq!(find(shown, "slot_ranges").split(' ').count(), 2);
        assert_eq!(find(shown, "source_node"), pair.ids[0]);
        assert_eq!(find(shown, "target_node"), pair.ids[1]);
        assert_eq!(find(shown, "remaining_repl_size"), ":0");
    }
    assert_eq!(find(&sent, "name").len(), 40);
    assert_eq!(find(&sent, "name"), find(&taken, "name"));
    let moved = pair.moved(5061);
    wait_for(&mut pair.first, "SET {bar}text other", &moved);
    wait_for(&mut pair.first, "DBSIZE", ":1");
    let second = &mut pair.second;
    wait_for(second, "DBSIZE", ":6");
    run(second, "GET {bar}text", b"$5\r\nvalue\r\n");
    support::expect_seconds_left(second, "{bar}ends", 1000);
    run(second, "LRANGE {bar}list 1 1", b"*1\r\n$1\r\nb\r\n");
    run(second, "HGET {bar}hash name", b"$5\r\nvalue\r\n");
    run(second, "ZSCORE {bar}scores b", b"$1\r\n2\r\n");
    run(second, "XLEN {bar}stream", b":1\r\n");
    run(second, "SET {bar}new value", OK);
    let back = format!(
        "CLUSTER MIGRATESLOTS SLOTSRANGE 5061 5061 NODE {}",
        pair.ids[0]
    );
    run(second, &back, OK);
    assert_eq!(find(&wait_for_end(second), "state"), "success");
    assert_eq!(list_moves(second).len(), 2);
    wait_for(&mut pair.first, "DBSIZE", ":8");
    run(&mut pair.first, "GET {bar}new", b"$5\r\nvalue\r\n");
}

#[test]
fn no_write_is_lost_while_slots_move() {
    let mut pair = start();
    let value = vec![b'x'; 1000];
    for number in 0..KEYS {
        set(
            &mut pair.first,
            format!("{{bar}}{number}").as_bytes(),
            &value,
        );
    }
    set(&mut pair.first, b"{bar}gone", b"value");
    pair.start_move("5000 5100");
    run(&mut pair.first, "DEL {bar}gone", b":1\r\n");
    let moved = pair.moved(5061);
    let mut written = 0;
    loop {
        let reply = ask(
            &mut pair.first,
            &format!("SET {{bar}}{} {written}", written % KEYS),
        );
        if reply != "+OK" {
            assert_eq!(reply, moved);
            break;
        }
        written += 1;
    }
    wait_for(&mut pair.first, "DBSIZE", ":0");
    wait_for(&mut pair.second, "DBSIZE", &format!(":{KEYS}"));
    for number in written.saturating_sub(KEYS)..written {
        let key = format!("{{bar}}{}", number % KEYS);
        let reply = support::bulk(number.to_string().as_bytes());
        exchange(
            &mut pair.second,
            &request(&[b"GET", key.as_bytes()]),
            &reply,
        );
    }
}

#[test]
fn a_source_that_dies_takes_its_move_along() {
    let mut pair = start();
    pair.fill();
    pair.start_move("5061 5061");
    let deadline = Instant::now() + LONGEST_WAIT;
    while list_moves(&mut pair.second).is_empty() {
        assert!(Instant::now() < deadline, "the move does not begin");
    }
    pair.servers[0].kill();
    assert_eq!(find(&wait_for_end(&mut pair.second), "state"), "failed");
    wait_for(&mut pair.second, "CLUSTER COUNTKEYSINSLOT 5061", ":0");
}

#[test]
fn a_move_ends_when_all_keys_are_removed() {
    let mut pair = start();
    pair.fill();
    pair.start_move("5061 5061");
    let again = format!(
        "CLUSTER MIGRATESLOTS SLOTSRANGE 5060 5061 NODE {}",
        pair.ids[1]
    );
    let error = b"-ERR I am already migrating slot 5061.\r\n";
    run(&mut pair.first, &again, error);
    run(&mut pair.first, "FLUSHALL", OK);
    assert_ne!(find(&wait_for_end(&mut pair.first), "state"), "success");
    run(&mut pair.first, "SET {bar}new value", OK);
    run(&mut pair.first, "DBSIZE", b":1\r\n");
    wait_for(&mut pair.second, "DBSIZE", ":0");
}

#[test]
fn a_target_that_dies_leaves_all_with_the_source() {
    let mut pair = start();
    pair.fill();
    pair.start_move("5061 5061");
    pair.servers[1].pause();
    pair.servers[1].kill();
    assert_eq!(find(&wait_for_end(&mut pair.first), "state"), "failed");
    pair.start_move("5061 5061");
    let shown = wait_for_end(&mut pair.first);
    assert_eq!(find(&shown, "state"), "failed");
    let message = "Unable to connect to target node: Connection refused";
    assert_eq!(find(&shown, "message"), message);
    run(&mut pair.first, "CLUSTER COUNTKEYSINSLOT 5061", b":64\r\n");
    pair.servers[1].start_again();
    wait_for(&mut pair.first, "SET {bar}new value", "+OK");
    run(&mut pair.first, "STRLEN {bar}63", b":1048576\r\n");
}
