use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, start_server};

const COUNT: usize = 300;
const MOST_BYTES: u64 = 1200;
const QUESTIONS: [&str; 8] = [
    "XRANGE stream - +",
    "XPENDING stream group",
    "XPENDING stream other",
    "XINFO GROUPS stream",
    "XLEN stream",
    "LRANGE list 0 -1",
    "TYPE list",
    "PEXPIRETIME list",
];
const CLAIMS: [&str; 13] = [
    "XCLAIM stream group second 0 1-1 2-1 IDLE 5000000",
    "XCLAIM stream group second 0 3-1 4-1 RETRYCOUNT 7 JUSTID IDLE 5000000",
    "XCLAIM stream group second 100000000 5-1",
    "XCLAIM stream other third 0 5-1 6-1 FORCE",
    "XCLAIM stream group second 0 10-1 11-1",
    "XCLAIM stream group second 0 5-1 LASTID 301-1",
    "XAUTOCLAIM stream group second 0 12-1 COUNT 5",
    "XAUTOCLAIM stream group third 0 20-1 COUNT 5 JUSTID",
    "XAUTOCLAIM stream group second 0 296-1",
    "XADD stream 400-1 a 1",
    "XREADGROUP GROUP group reader COUNT 1 STREAMS stream >",
    "XGROUP SETID stream group 100-1",
    "XREADGROUP GROUP group reader COUNT 2 STREAMS stream >",
];

fn send_line(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn answer(connection: &mut Connection, line: &str) -> String {
    let end = bulk(b"end of the reply");
    send_line(connection, line);
    connection.send(&request(&[b"PING", b"end of the reply"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
    String::from_utf8_lossy(&reply).into()
}

fn change(primary: &mut Connection, line: &str) {
    let reply = answer(primary, line);
    assert!(!reply.starts_with('-'), "{line}: {reply}");
}

fn wait_for_replica(primary: &mut Connection, replica: &mut Connection, mark: &str) {
    let mark = mark.replace(' ', "_");
    run(primary, &format!("SET mark {mark}"), OK);
    let deadline = Instant::now() + Duration::from_secs(20);
    let arrived = answer(primary, "GET mark");
    while answer(replica, "GET mark") != arrived {
        assert!(Instant::now() < deadline, "{mark} did not arrive");
        sleep(Duration::from_millis(1));
    }
}

fn wait_until_copied(primary: &mut Connection) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !answer(primary, "INFO replication").contains("state=online") {
        assert!(Instant::now() < deadline, "the replica has no copy");
        sleep(Duration::from_millis(1));
    }
}

fn position(primary: &mut Connection) -> u64 {
    let text = answer(primary, "INFO replication");
    let start = text.split("master_repl_offset:").nth(1).unwrap();
    start.split("\r\n").next().unwrap().parse().unwrap()
}

fn fill(primary: &mut Connection) {
    let items: Vec<_> = (0..COUNT).map(|number| format!("item{number}")).collect();
    change(primary, &format!("RPUSH list {}", items.join(" ")));
    for number in 1..=COUNT {
        change(
            primary,
            &format!("XADD stream {number}-1 a {number} b text"),
        );
    }
    for line in [
        "XGROUP CREATE stream group 0",
        "XGROUP CREATE stream other 0",
        "XREADGROUP GROUP group reader STREAMS stream >",
        "XDEL stream 10-1 14-1 298-1",
    ] {
        change(primary, line);
    }
}

fn follow(replica: &mut Connection, server: &OwnServer) {
    let line = format!("REPLICAOF 127.0.0.1 {}", server.port());
    run(replica, &line, OK);
}

fn start_pair() -> (OwnServer, OwnServer, Connection, Connection) {
    let (first, second) = (start_server(), start_server());
    let mut primary = first.connect("primary: ");
    let mut replica = second.connect("replica: ");
    follow(&mut replica, &first);
    wait_for_replica(&mut primary, &mut replica, "started");
    wait_until_copied(&mut primary);
    fill(&mut primary);
    (first, second, primary, replica)
}

fn count_deliveries(connection: &mut Connection) -> Vec<String> {
    let numbers = 1..=COUNT;
    let counts = numbers.map(|number| {
        let shown = answer(
            connection,
            &format!("XPENDING stream group {number}-1 {number}-1 1"),
        );
        let mut lines = shown.lines();
        let owner = lines.nth(5).unwrap_or_default().to_string();
        format!("{number} {owner} {}", lines.nth(1).unwrap_or_default())
    });
    counts.collect()
}

fn find_long_idle(connection: &mut Connection) -> Vec<String> {
    let shown = answer(
        connection,
        "XPENDING stream group IDLE 4000000 - + 1000 second",
    );
    let lines = shown.lines().filter(|line| !line.starts_with(':'));
    lines.map(String::from).collect()
}

fn compare(primary: &mut Connection, replica: &mut Connection, after: &str) {
    wait_for_replica(primary, replica, after);
    for question in QUESTIONS {
        let same = answer(primary, question) == answer(replica, question);
        assert!(same, "{question} after {after}");
    }
    assert_eq!(find_long_idle(primary), find_long_idle(replica), "{after}");
}

fn check_sent(primary: &mut Connection, before: u64, after: &str) {
    let sent = position(primary) - before;
    assert!(sent < MOST_BYTES, "{sent} bytes for {after}");
}

fn change_briefly(primary: &mut Connection, line: &str) {
    let before = position(primary);
    change(primary, line);
    check_sent(primary, before, line);
}

#[test]
fn claimed_entries_are_sent_without_the_stream() {
    let (_first, _second, mut primary, mut replica) = start_pair();
    for line in CLAIMS {
        change_briefly(&mut primary, line);
        compare(&mut primary, &mut replica, line);
    }
    let counts = count_deliveries(&mut primary);
    assert_eq!(count_deliveries(&mut replica), counts);
}

#[test]
fn entries_read_again_are_sent_without_the_others() {
    let (_first, _second, mut primary, mut replica) = start_pair();
    for line in [
        "XREADGROUP GROUP group reader COUNT 3 STREAMS stream 0",
        "XREADGROUP GROUP group reader COUNT 3 STREAMS stream 290-1",
        "XREADGROUP GROUP other reader COUNT 3 STREAMS stream >",
        "XREADGROUP GROUP other reader COUNT 2 STREAMS stream stream 0 >",
    ] {
        change_briefly(&mut primary, line);
        compare(&mut primary, &mut replica, line);
    }
}

#[test]
fn a_key_goes_to_another_database_without_its_value() {
    let (_first, _second, mut primary, mut replica) = start_pair();
    for line in [
        "COPY list list DB 1",
        "COPY list copied DB 1 REPLACE",
        "COPY list copied DB 1",
        "EXPIRE list 1000",
        "MOVE list 1",
        "MOVE list 2",
        "MOVE stream 1",
    ] {
        change_briefly(&mut primary, line);
        for number in ["1", "2", "0"] {
            for connection in [&mut primary, &mut replica] {
                run(connection, &format!("SELECT {number}"), OK);
            }
            compare(&mut primary, &mut replica, line);
        }
    }
}

#[test]
fn moves_in_a_transaction_arrive_in_order() {
    let (_first, _second, mut primary, mut replica) = start_pair();
    let before = position(&mut primary);
    run(&mut primary, "MULTI", OK);
    for line in [
        "RPUSH list last",
        "MOVE list 1",
        "SELECT 1",
        "LPOP list",
        "COPY list list DB 0",
        "RPUSH list more",
        "SELECT 0",
        "XCLAIM stream group second 0 7-1",
        "XAUTOCLAIM stream group third 0 7-1 COUNT 2",
    ] {
        run(&mut primary, line, b"+QUEUED\r\n");
    }
    change(&mut primary, "EXEC");
    check_sent(&mut primary, before, "a transaction");
    for number in ["1", "0"] {
        for connection in [&mut primary, &mut replica] {
            run(connection, &format!("SELECT {number}"), OK);
        }
        compare(&mut primary, &mut replica, "a transaction");
    }
}

#[test]
fn claims_reach_the_replica_of_a_replica() {
    let (_first, second, mut primary, mut middle) = start_pair();
    let third = start_server();
    let mut last = third.connect("last: ");
    wait_for_replica(&mut primary, &mut middle, "filled");
    follow(&mut last, &second);
    wait_for_replica(&mut primary, &mut last, "copied");
    wait_until_copied(&mut middle);
    for line in CLAIMS {
        change(&mut primary, line);
        compare(&mut primary, &mut last, line);
    }
    let counts = count_deliveries(&mut primary);
    assert_eq!(count_deliveries(&mut last), counts);
}
