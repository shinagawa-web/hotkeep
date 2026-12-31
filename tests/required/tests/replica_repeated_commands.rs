use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, start_server};

const COUNT: usize = 300;
const MOST_BYTES: u64 = 1200;
const ALL_KEYS: [&str; 15] = [
    "list", "set", "other", "zset", "scores", "places", "hash", "stream", "log", "logs", "text",
    "bits", "target", "copied", "moved",
];
const ON_ONE_KEY: [&str; 25] = [
    "BITFIELD text SET u8 8 255 INCRBY u8 0 1",
    "GEOADD places 1 1 added",
    "GEOADD places XX CH 1 2 m5",
    "GETEX text EX 1000",
    "GETEX text PERSIST",
    "EXPIRE text 1000",
    "PERSIST text",
    "EXPIRE list 1000",
    "PERSIST list",
    "PFADD log added more",
    "PFCOUNT log",
    "PFADD log another",
    "XGROUP CREATE stream second 0",
    "XGROUP CREATE stream third $ ENTRIESREAD 5",
    "XGROUP CREATECONSUMER stream group idle",
    "XGROUP SETID stream group 5-1",
    "XREADGROUP GROUP group reader COUNT 5 STREAMS stream >",
    "XGROUP DELCONSUMER stream group idle",
    "XGROUP DESTROY stream second",
    "XACK stream group 6-1",
    "XDEL stream 7-1",
    "XSETID stream 999999-1",
    "RENAME list moved",
    "RENAMENX moved list",
    "COPY hash copied",
];
const FROM_OTHER_KEYS: [&str; 24] = [
    "BITOP OR target text bits",
    "BITOP NOT text text",
    "COPY zset target REPLACE",
    "SUNIONSTORE target set other",
    "SUNIONSTORE set set other",
    "SINTERSTORE target set other",
    "SDIFFSTORE target set other",
    "SINTERSTORE target set missing",
    "ZUNIONSTORE target 3 zset scores set WEIGHTS 0.1 0.2 0.3",
    "ZUNIONSTORE zset 2 zset scores",
    "ZINTERSTORE target 2 zset scores AGGREGATE MAX",
    "ZDIFFSTORE target 2 zset missing",
    "ZRANGESTORE target zset 10 -10 REV",
    "GEOSEARCHSTORE target places FROMLONLAT 1 1 BYRADIUS 9000 km",
    "GEORADIUS places 1 1 9000 km STORE target",
    "GEORADIUSBYMEMBER places m5 9000 km STOREDIST target",
    "PFMERGE log logs",
    "PFMERGE copied log logs",
    "SORT list ALPHA DESC STORE target",
    "SORT list ALPHA STORE list",
    "RENAME target text",
    "RENAMENX text target",
    "RENAMENX target zset",
    "COPY target zset",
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

fn joined(start: &str, item: impl Fn(usize) -> String) -> String {
    let items: Vec<_> = (0..COUNT).map(item).collect();
    format!("{start} {}", items.join(" "))
}

fn fill(primary: &mut Connection) {
    for line in [
        joined("RPUSH list", |number| format!("item{}", number * 7 % COUNT)),
        joined("SADD set", |number| format!("m{number}")),
        joined("SADD other", |number| format!("m{}", number + 100)),
        joined("ZADD zset", |number| format!("{number}.1 m{number}")),
        joined("ZADD scores", |number| format!("{number}.7 m{number}")),
        joined("GEOADD places", |number| {
            format!("{} {} m{number}", number % 170, number % 80)
        }),
        joined("HSET hash", |number| format!("f{number} {number}")),
        joined("PFADD log", |number| format!("a{number}")),
        joined("PFADD logs", |number| format!("b{number}")),
        format!("SET text {}", "x".repeat(8000)),
        format!("SET bits {}", "y".repeat(8000)),
    ] {
        change(primary, &line);
    }
    for number in 1..=COUNT {
        change(primary, &format!("XADD stream {number}-1 a {number}"));
    }
    change(primary, "XGROUP CREATE stream group 0");
}

fn start_pair() -> (OwnServer, OwnServer, Connection, Connection) {
    let (first, second) = (start_server(), start_server());
    let mut primary = first.connect("primary: ");
    let mut replica = second.connect("replica: ");
    let follow = format!("REPLICAOF 127.0.0.1 {}", first.port());
    run(&mut replica, &follow, OK);
    wait_for_replica(&mut primary, &mut replica, "started");
    wait_until_copied(&mut primary);
    fill(&mut primary);
    (first, second, primary, replica)
}

fn questions(kind: &str, key: &str) -> Vec<String> {
    let value = match kind {
        "none" => return Vec::new(),
        "string" => format!("GET {key}"),
        "list" => format!("LRANGE {key} 0 -1"),
        "set" => format!("SORT_RO {key} ALPHA"),
        "zset" => format!("ZRANGE {key} 0 -1 WITHSCORES"),
        "hash" => format!("HLEN {key}"),
        _ => format!("XRANGE {key} - +"),
    };
    vec![value, format!("PEXPIRETIME {key}")]
}

fn compare(primary: &mut Connection, replica: &mut Connection, after: &str) {
    wait_for_replica(primary, replica, after);
    let groups = ["XINFO GROUPS stream", "XPENDING stream group"];
    let mut all = Vec::from(groups.map(String::from));
    for key in ALL_KEYS {
        let kind = answer(primary, &format!("TYPE {key}"));
        let kind = kind[1..].split("\r\n").next().unwrap();
        all.push(format!("TYPE {key}"));
        all.extend(questions(kind, key));
    }
    for question in all {
        let same = answer(primary, &question) == answer(replica, &question);
        assert!(same, "{question} after {after}");
    }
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

fn check_each(lines: &[&str]) {
    let (_first, _second, mut primary, mut replica) = start_pair();
    for line in lines {
        change_briefly(&mut primary, line);
        compare(&mut primary, &mut replica, line);
    }
}

#[test]
fn commands_on_one_key_are_sent_without_its_value() {
    check_each(&ON_ONE_KEY);
}

#[test]
fn commands_on_other_keys_are_sent_without_values() {
    check_each(&FROM_OTHER_KEYS);
}

#[test]
fn repeated_commands_see_earlier_changes_of_a_transaction() {
    let (_first, _second, mut primary, mut replica) = start_pair();
    let before = position(&mut primary);
    run(&mut primary, "MULTI", OK);
    for line in [
        "DEL other scores",
        "SADD other fresh",
        "SUNIONSTORE target set other",
        "SDIFFSTORE set target other",
        "RENAME target other",
        "ZADD scores 5 fresh",
        "ZUNIONSTORE target 2 scores zset",
        "SELECT 1",
        "SADD set elsewhere",
        "SUNIONSTORE target set other",
        "SELECT 0",
        "COPY target copied",
    ] {
        run(&mut primary, line, b"+QUEUED\r\n");
    }
    change(&mut primary, "EXEC");
    check_sent(&mut primary, before, "a transaction");
    compare(&mut primary, &mut replica, "a transaction");
    for connection in [&mut primary, &mut replica] {
        run(connection, "SELECT 1", OK);
        run(connection, "SCARD target", b":1\r\n");
        run(connection, "SELECT 0", OK);
    }
}

#[test]
fn keys_that_ended_are_not_read_by_the_replica() {
    let (_first, _second, mut primary, mut replica) = start_pair();
    change(&mut primary, "EXPIRE set 1000");
    change_briefly(&mut primary, "SUNIONSTORE target set other");
    compare(&mut primary, &mut replica, "a key with an end");
    for line in ["PEXPIRE other 30", "PEXPIRE target 30"] {
        change(&mut primary, line);
    }
    sleep(Duration::from_millis(60));
    change(&mut primary, "SUNIONSTORE copied set other");
    change(&mut primary, "RENAMENX set target");
    compare(&mut primary, &mut replica, "a key that ended");
}

#[test]
fn sorted_values_of_a_set_and_of_other_keys_arrive() {
    let (_first, _second, mut primary, mut replica) = start_pair();
    for line in [
        "SORT set BY nosort STORE target",
        "SORT set ALPHA GET # GET text STORE copied",
        "SORT missing STORE target",
    ] {
        change(&mut primary, line);
        compare(&mut primary, &mut replica, line);
    }
}
