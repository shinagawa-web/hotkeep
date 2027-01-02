use std::thread::sleep;
use std::time::{Duration, Instant};

use support::{
    Connection, MISSING, OK, OwnServer, request, run, start_cluster, start_cluster_with_replicas,
};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const LIST: &str = "CLUSTER GETSLOTMIGRATIONS";
const CANCEL: &str = "CLUSTER CANCELSLOTMIGRATIONS";
const EMPTY: &[u8] = b"*0\r\n";
const NO_MOVES: &[u8] = b"-ERR No migrations ongoing\r\n";
const SYNTAX: &str = "syntax error";
const NO_RANGES: &str = "No slot ranges specified";
const NO_LAST_SLOT: &str = "No end slot for final slot range";
const NOT_A_SLOT: &str = "Invalid or out of range slot";
const TWO_SHARDS: &str = "Requested slots span multiple shards";
const NOT_MINE: &str = "Slots are not served by this node.";
const TWO_MOVES: &str = "Slot ranges in migrations overlap";
const LONGEST_WAIT: Duration = Duration::from_secs(10);

struct Pair {
    _servers: Vec<OwnServer>,
    first: Connection,
    second: Connection,
    ids: [String; 2],
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap()
}

fn find_id(connection: &mut Connection) -> String {
    connection.send(&request(&[b"CLUSTER", b"MYID"]));
    assert_eq!(read_line(connection), "$40\r\n");
    read_line(connection).trim_end().into()
}

fn start() -> Pair {
    let servers = start_cluster(2);
    let [mut first, mut second] = [0, 1].map(|number| servers[number].connect("server: "));
    let ids = [&mut first, &mut second].map(find_id);
    Pair {
        _servers: servers,
        first,
        second,
        ids,
    }
}

impl Pair {
    fn name(&self, words: &str) -> String {
        let words = words.replace("MYSELF", &self.ids[0]);
        words.replace("OTHER", &self.ids[1])
    }

    #[track_caller]
    fn refuse(&mut self, words: &str, error: &str) {
        let line = format!("CLUSTER MIGRATESLOTS {}", self.name(words));
        let error = format!("-ERR {}\r\n", self.name(error));
        run(&mut self.first, &line, error.as_bytes());
    }

    #[track_caller]
    fn refuse_all(&mut self, steps: &[(&str, &str)]) {
        for (words, error) in steps {
            self.refuse(words, error);
        }
        run(&mut self.first, LIST, EMPTY);
        run(&mut self.second, LIST, EMPTY);
    }
}

#[test]
fn without_a_move_the_list_is_empty_and_nothing_can_be_cancelled() {
    let mut pair = start();
    for connection in [&mut pair.first, &mut pair.second] {
        run(connection, LIST, EMPTY);
        run(connection, CANCEL, NO_MOVES);
        run(connection, "cluster getslotmigrations", EMPTY);
        run(connection, "cluster cancelslotmigrations", NO_MOVES);
    }
}

#[test]
fn words_in_wrong_places_are_refused() {
    start().refuse_all(&[
        ("a b", SYNTAX),
        ("1 1 NODE OTHER", SYNTAX),
        ("NODE OTHER SLOTSRANGE 1 2", SYNTAX),
        ("SLOTSRANGE 1 2", SYNTAX),
        ("SLOTSRANGE 1 2 NODE", SYNTAX),
        ("SLOTSRANGE 1 2 3 4", SYNTAX),
        ("SLOTSRANGE 1 2 x 3 NODE OTHER", SYNTAX),
        ("SLOTSRANGE 1 2 other OTHER", SYNTAX),
        ("SLOTSRANGE 1 2 NODE OTHER x", SYNTAX),
        ("SLOTSRANGE 1 2 NODE OTHER 3 4 NODE OTHER", SYNTAX),
        ("slotsrange 1 2 node OTHER slotsrange", NO_RANGES),
        ("SLOTSRANGE NODE OTHER", NO_RANGES),
    ]);
}

#[test]
fn slots_are_read_one_range_after_the_other() {
    start().refuse_all(&[
        ("SLOTSRANGE x 2 NODE OTHER", NO_RANGES),
        ("SLOTSRANGE 01 1 NODE OTHER", NO_RANGES),
        ("SLOTSRANGE +1 1 NODE OTHER", NO_RANGES),
        ("SLOTSRANGE 99999999999999999999 2 NODE OTHER", NO_RANGES),
        ("SLOTSRANGE 1", NO_LAST_SLOT),
        ("SLOTSRANGE 1 2 3", NO_LAST_SLOT),
        ("SLOTSRANGE 1 2 NODE OTHER SLOTSRANGE 4", NO_LAST_SLOT),
        ("SLOTSRANGE 16384", NOT_A_SLOT),
        ("SLOTSRANGE -1 x", NOT_A_SLOT),
        ("SLOTSRANGE 1 x NODE OTHER", NOT_A_SLOT),
        ("SLOTSRANGE 1 01 NODE OTHER", NOT_A_SLOT),
        ("SLOTSRANGE 1 16384 NODE OTHER", NOT_A_SLOT),
        ("SLOTSRANGE 1 2 3 NODE OTHER", NOT_A_SLOT),
        (
            "SLOTSRANGE 2 1 x",
            "Start slot number 2 is greater than end slot number 1.",
        ),
        (
            "SLOTSRANGE 1 5 5 4 NODE OTHER",
            "Start slot number 5 is greater than end slot number 4.",
        ),
    ]);
}

#[test]
fn ranges_must_not_overlap() {
    start().refuse_all(&[
        (
            "SLOTSRANGE 1 5 5 6 9 3",
            "Slot range 5-6 overlaps with previous range 1-5.",
        ),
        (
            "SLOTSRANGE 3 3 1 1 2 3 NODE OTHER",
            "Slot range 2-3 overlaps with previous range 3-3.",
        ),
        (
            "SLOTSRANGE 20 30 25 26 NODE OTHER",
            "Slot range 25-26 overlaps with previous range 20-30.",
        ),
        (
            "SLOTSRANGE 1 1 NODE OTHER SLOTSRANGE 1 1 1 1",
            "Slot range 1-1 overlaps with previous range 1-1.",
        ),
        (
            "SLOTSRANGE 1 5 NODE OTHER SLOTSRANGE 5 6 NODE OTHER",
            TWO_MOVES,
        ),
        (
            "SLOTSRANGE 3 3 1 2 NODE OTHER SLOTSRANGE 2 2 NODE x",
            TWO_MOVES,
        ),
        ("SLOTSRANGE 1 1 NODE OTHER SLOTSRANGE 1 1 x", TWO_MOVES),
        (
            "SLOTSRANGE 1 1 NODE OTHER SLOTSRANGE 3 3 NODE OTHER SLOTSRANGE 1 1",
            TWO_MOVES,
        ),
    ]);
}

#[test]
fn only_slots_of_this_server_can_move() {
    let mut pair = start();
    pair.refuse_all(&[
        ("SLOTSRANGE 9000 9000 NODE OTHER", NOT_MINE),
        ("SLOTSRANGE 9000 9000 NODE MYSELF", NOT_MINE),
        ("SLOTSRANGE 9000 9000", NOT_MINE),
        ("SLOTSRANGE 1 8192 NODE x", TWO_SHARDS),
        ("SLOTSRANGE 9000 9000 1 1 1 1 NODE OTHER", TWO_SHARDS),
        ("SLOTSRANGE 1 1 9000 9000 x", TWO_SHARDS),
        (
            "SLOTSRANGE 1 1 NODE OTHER SLOTSRANGE 9000 9000 NODE x",
            NOT_MINE,
        ),
    ]);
    run(&mut pair.first, "CLUSTER DELSLOTS 10", OK);
    let error = "Slot 10 has no node served.";
    for words in [
        "SLOTSRANGE 10 10 NODE x",
        "SLOTSRANGE 10 10 5 4",
        "SLOTSRANGE 1 16383 NODE OTHER",
        "SLOTSRANGE 9000 9000 10 10",
        "SLOTSRANGE 30 30 1 1 1 40 NODE OTHER",
    ] {
        pair.refuse(words, error);
    }
}

#[test]
fn the_target_must_be_another_known_server() {
    let long = "x".repeat(40);
    let words = format!("SLOTSRANGE 1 2 NODE {long}");
    let error = format!("Unknown node name: {long}");
    let myself = "Target node can not be this node.";
    let mut pair = start();
    pair.refuse_all(&[
        ("SLOTSRANGE 1 2 NODE zz x", "Invalid node name: zz"),
        (&words, &error),
        ("SLOTSRANGE 1 2 NODE MYSELF", myself),
        (
            "SLOTSRANGE 1 2 NODE OTHER SLOTSRANGE 3 3 NODE MYSELF",
            myself,
        ),
        (
            "SLOTSRANGE 1 2 NODE zz SLOTSRANGE x 3",
            "Invalid node name: zz",
        ),
    ]);
    let words = ["CLUSTER", "MIGRATESLOTS", "SLOTSRANGE", "1", "1", "NODE"];
    let mut words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    words.push(b"a\r\nb");
    let error = b"-ERR Invalid node name: a  b\r\n";
    support::exchange(&mut pair.first, &request(&words), error);
}

#[test]
fn a_slot_that_moves_by_hand_refuses_all_others() {
    let mut pair = start();
    let other = pair.ids[1].clone();
    let migrating = "Slots are being manually migrated";
    let imported = "Slots are being manually imported";
    let steps = [
        (format!("20 MIGRATING {other}"), migrating),
        (format!("9000 IMPORTING {other}"), imported),
        ("20 STABLE".into(), imported),
        ("9000 STABLE".into(), SYNTAX),
    ];
    for (words, error) in steps {
        run(&mut pair.first, &format!("CLUSTER SETSLOT {words}"), OK);
        pair.refuse("a b", error);
    }
}

#[test]
fn a_replica_moves_no_slots() {
    let servers = start_cluster_with_replicas(1, &[0]);
    let mut replica = servers[1].connect("replica: ");
    let error = b"-ERR Slot migration can only be used on primary nodes.\r\n";
    run(&mut replica, "CLUSTER MIGRATESLOTS a b", error);
    run(&mut replica, LIST, EMPTY);
    run(&mut replica, CANCEL, NO_MOVES);
}

#[test]
fn inside_of_transactions_and_scripts() {
    let mut pair = start();
    let connection = &mut pair.first;
    run(connection, "MULTI", OK);
    for line in [LIST, CANCEL, "CLUSTER MIGRATESLOTS a b"] {
        run(connection, line, QUEUED);
    }
    let replies = b"*3\r\n*0\r\n-ERR No migrations ongoing\r\n-ERR syntax error\r\n";
    run(connection, "EXEC", replies);
    for (call, reply) in [
        ("'GETSLOTMIGRATIONS'", EMPTY),
        (
            "'CANCELSLOTMIGRATIONS'",
            b"-ERR No migrations ongoing script: on @user_script:1.\r\n",
        ),
        (
            "'MIGRATESLOTS','SLOTSRANGE','1','1','NODE','zz'",
            b"-ERR Invalid node name: zz script: on @user_script:1.\r\n",
        ),
    ] {
        let text = format!("return redis.call('CLUSTER',{call})");
        let words = [&b"EVAL"[..], text.as_bytes(), b"0"];
        support::exchange(connection, &request(&words), reply);
    }
}

#[test]
fn only_a_slot_that_moves_is_answered_with_ok() {
    let mut pair = start();
    run(&mut pair.first, "SET bar value", OK);
    let words = pair.name("CLUSTER MIGRATESLOTS SLOTSRANGE 5061 5061 1 2 NODE OTHER");
    let words: Vec<_> = words.split(' ').map(str::as_bytes).collect();
    pair.first.send(&request(&words));
    let reply = read_line(&mut pair.first);
    if reply.starts_with('-') {
        run(&mut pair.first, LIST, EMPTY);
        run(&mut pair.first, CANCEL, NO_MOVES);
        run(&mut pair.first, "GET bar", b"$5\r\nvalue\r\n");
        return;
    }
    assert_eq!(reply, "+OK\r\n");
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        run(&mut pair.second, "ASKING", OK);
        pair.second.send(&request(&[b"GET", b"bar"]));
        let found = read_line(&mut pair.second);
        if found == "$5\r\n" {
            pair.second.expect_reply(b"value\r\n");
            break;
        }
        assert!(
            found.starts_with("-MOVED") || found.as_bytes() == MISSING,
            "{found}"
        );
        assert!(Instant::now() < deadline, "the slot does not move");
        sleep(Duration::from_millis(20));
    }
}
