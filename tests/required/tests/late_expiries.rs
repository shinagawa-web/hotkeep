use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, request, run, start_server};

/// The keys end at most 1100 milliseconds after the change that comes before this wait.
const LATE: Duration = Duration::from_millis(1200);

struct Pair {
    first: OwnServer,
    second: OwnServer,
    primary: Connection,
    replica: Connection,
}

fn wait_for(connection: &mut Connection, line: &str, wanted: &[u8]) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        connection.send(&request(&words));
        let (reply, _) = connection.receive_for(Duration::from_millis(10));
        if reply == wanted {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{line}: {}",
            reply.escape_ascii()
        );
    }
}

fn start_pair() -> Pair {
    let (first, second) = (start_server(), start_server());
    let mut primary = first.connect("primary: ");
    let mut replica = second.connect("replica: ");
    let follow = format!("REPLICAOF 127.0.0.1 {}", first.port());
    run(&mut replica, &follow, OK);
    run(&mut primary, "SET mark started", OK);
    wait_for(&mut replica, "GET mark", b"$7\r\nstarted\r\n");
    Pair {
        first,
        second,
        primary,
        replica,
    }
}

impl Pair {
    fn change(&mut self, lines: &[(&str, &str)]) {
        for (line, reply) in lines {
            run(&mut self.primary, line, reply.as_bytes());
        }
    }

    fn change_late(&mut self, early: &[(&str, &str)], late: &[(&str, &str)]) {
        self.change(early);
        self.change(&[("SET mark early", "+OK\r\n")]);
        wait_for(&mut self.replica, "GET mark", b"$5\r\nearly\r\n");
        self.second.pause();
        self.change(late);
        self.change(&[("SET mark late", "+OK\r\n")]);
        sleep(LATE);
        self.second.go_on();
        wait_for(&mut self.replica, "GET mark", b"$4\r\nlate\r\n");
    }
}

#[test]
fn a_key_extended_before_its_end_stays_on_a_late_replica() {
    let mut pair = start_pair();
    let early = [
        ("SET text a PX 1000", "+OK\r\n"),
        ("RPUSH list a b", ":2\r\n"),
        ("PEXPIRE list 1000", ":1\r\n"),
        ("SET twice a PX 1000", "+OK\r\n"),
    ];
    let late = [
        ("EXPIRE text 1000", ":1\r\n"),
        ("EXPIRE list 1000 GT", ":1\r\n"),
        ("PEXPIRE twice 1100", ":1\r\n"),
        ("EXPIRE twice 1000", ":1\r\n"),
    ];
    pair.change_late(&early, &late);
    run(&mut pair.replica, "GET text", b"$1\r\na\r\n");
    run(&mut pair.replica, "LLEN list", b":2\r\n");
    run(&mut pair.replica, "GET twice", b"$1\r\na\r\n");
}

#[test]
fn a_key_set_and_extended_before_its_end_arrives_late() {
    let mut pair = start_pair();
    let late = [
        ("SET text a PX 1000", "+OK\r\n"),
        ("EXPIRE text 1000", ":1\r\n"),
        ("RPUSH list a b", ":2\r\n"),
        ("PEXPIRE list 1000", ":1\r\n"),
        ("RPUSH list c", ":3\r\n"),
        ("EXPIRE list 1000", ":1\r\n"),
    ];
    pair.change_late(&[], &late);
    run(&mut pair.replica, "GET text", b"$1\r\na\r\n");
    run(&mut pair.replica, "LLEN list", b":3\r\n");
}

#[test]
fn other_changes_before_the_end_arrive_late() {
    let mut pair = start_pair();
    let early = [
        ("SET kept a PX 1000", "+OK\r\n"),
        ("SET read a PX 1000", "+OK\r\n"),
        ("SET lasting a PX 1000", "+OK\r\n"),
        ("HSET hash a 1 b 2", ":2\r\n"),
        ("HPEXPIRE hash 1000 FIELDS 2 a b", "*2\r\n:1\r\n:1\r\n"),
    ];
    let late = [
        ("SET kept b KEEPTTL", "+OK\r\n"),
        ("EXPIRE kept 1000", ":1\r\n"),
        ("GETEX read EX 1000", "$1\r\na\r\n"),
        ("PERSIST lasting", ":1\r\n"),
        ("HEXPIRE hash 1000 FIELDS 1 a", "*1\r\n:1\r\n"),
        ("HPERSIST hash FIELDS 1 b", "*1\r\n:1\r\n"),
        ("EXPIRE hash 1000", ":1\r\n"),
    ];
    pair.change_late(&early, &late);
    run(&mut pair.replica, "GET kept", b"$1\r\nb\r\n");
    run(&mut pair.replica, "GET read", b"$1\r\na\r\n");
    run(&mut pair.replica, "TTL lasting", b":-1\r\n");
    run(
        &mut pair.replica,
        "HMGET hash a b",
        b"*2\r\n$1\r\n1\r\n$1\r\n2\r\n",
    );
}

#[test]
fn an_ended_key_is_hidden_and_leaves_a_replica() {
    let mut pair = start_pair();
    let late = [("SET ended a PX 300", "+OK\r\n")];
    pair.change_late(&[("SET other a PX 300", "+OK\r\n")], &late);
    for key in ["ended", "other"] {
        run(&mut pair.replica, &format!("GET {key}"), MISSING);
        run(&mut pair.replica, &format!("EXISTS {key}"), b":0\r\n");
    }
    wait_for(&mut pair.replica, "DBSIZE", b":1\r\n");
    run(&mut pair.replica, "RANDOMKEY", b"$4\r\nmark\r\n");
}

#[test]
fn a_replica_that_becomes_a_primary_removes_ended_keys() {
    let mut pair = start_pair();
    pair.change(&[
        ("SET ended a PX 1000", "+OK\r\n"),
        ("SET mark last", "+OK\r\n"),
    ]);
    wait_for(&mut pair.replica, "GET mark", b"$4\r\nlast\r\n");
    pair.first.pause();
    sleep(LATE);
    run(&mut pair.replica, "GET ended", MISSING);
    run(&mut pair.replica, "REPLICAOF NO ONE", OK);
    wait_for(&mut pair.replica, "DBSIZE", b":1\r\n");
}

const PARTS: [(&str, &str); 7] = [
    ("RPUSH list a b", ":2\r\n"),
    ("SADD set a b", ":2\r\n"),
    ("HSET hash a 1 b 2", ":2\r\n"),
    ("ZADD zset 1 a 2 b", ":2\r\n"),
    ("SET text some", "+OK\r\n"),
    ("XADD stream 1-1 a 1", "$3\r\n1-1\r\n"),
    ("XGROUP CREATE stream group 0", "+OK\r\n"),
];
const EXPIRING: [&str; 6] = ["list", "set", "hash", "zset", "text", "stream"];
const PART_CHANGES: [(&str, &str); 12] = [
    ("RPUSH list c", ":3\r\n"),
    ("LPOP list", "$1\r\na\r\n"),
    ("SREM set a", ":1\r\n"),
    ("SADD set c", ":1\r\n"),
    ("HINCRBY hash a 5", ":6\r\n"),
    ("HDEL hash b", ":1\r\n"),
    ("HEXPIRE hash 1000 FIELDS 1 a", "*1\r\n:1\r\n"),
    ("ZINCRBY zset 5 a", "$1\r\n6\r\n"),
    ("APPEND text -more", ":9\r\n"),
    ("XADD stream 2-1 a 2", "$3\r\n2-1\r\n"),
    (
        "XREADGROUP GROUP group reader COUNT 1 STREAMS stream >",
        "*1\r\n*2\r\n$6\r\nstream\r\n*1\r\n*2\r\n$3\r\n1-1\r\n*2\r\n$1\r\na\r\n$1\r\n1\r\n",
    ),
    ("XTRIM stream MAXLEN 1", ":1\r\n"),
];
const CHANGED: [(&str, &str); 7] = [
    ("LRANGE list 0 -1", "*2\r\n$1\r\nb\r\n$1\r\nc\r\n"),
    ("SORT_RO set ALPHA", "*2\r\n$1\r\nb\r\n$1\r\nc\r\n"),
    ("HGETALL hash", "*2\r\n$1\r\na\r\n$1\r\n6\r\n"),
    ("ZRANGE zset 0 -1", "*2\r\n$1\r\nb\r\n$1\r\na\r\n"),
    ("GET text", "$9\r\nsome-more\r\n"),
    ("XLEN stream", ":1\r\n"),
    (
        "XPENDING stream group",
        "*4\r\n:1\r\n$3\r\n1-1\r\n$3\r\n1-1\r\n*1\r\n*2\r\n$6\r\nreader\r\n$1\r\n1\r\n",
    ),
];

fn check_all(connection: &mut Connection, lines: &[(&str, &str)]) {
    for (line, reply) in lines {
        run(connection, line, reply.as_bytes());
    }
}

impl Pair {
    fn start_parts(&mut self) {
        self.change(&PARTS);
        self.expire_parts("PEXPIRE");
    }

    fn expire_parts(&mut self, name: &str) {
        for key in EXPIRING {
            self.change(&[(&format!("{name} {key} 1000"), ":1\r\n")]);
        }
        self.change(&[("SET mark expiring", "+OK\r\n")]);
    }
}

#[test]
fn changes_of_parts_before_the_end_arrive_late() {
    let mut pair = start_pair();
    pair.start_parts();
    wait_for(&mut pair.replica, "GET mark", b"$8\r\nexpiring\r\n");
    pair.second.pause();
    pair.change(&PART_CHANGES);
    pair.expire_parts("EXPIRE");
    pair.change(&[("SET mark late", "+OK\r\n")]);
    sleep(LATE);
    pair.second.go_on();
    wait_for(&mut pair.replica, "GET mark", b"$4\r\nlate\r\n");
    check_all(&mut pair.replica, &CHANGED);
}

#[test]
fn changes_of_parts_reach_a_watched_key_on_the_replica_of_a_late_replica() {
    let mut pair = start_pair();
    let third = start_server();
    let mut last = third.connect("last: ");
    let follow = format!("REPLICAOF 127.0.0.1 {}", pair.second.port());
    run(&mut last, &follow, OK);
    pair.change(&[("SET mark third", "+OK\r\n")]);
    wait_for(&mut last, "GET mark", b"$5\r\nthird\r\n");
    pair.start_parts();
    wait_for(&mut last, "GET mark", b"$8\r\nexpiring\r\n");
    pair.second.pause();
    pair.change(&PART_CHANGES);
    pair.expire_parts("EXPIRE");
    pair.change(&[("SET mark late", "+OK\r\n")]);
    sleep(LATE);
    run(
        &mut last,
        "EXISTS list set hash zset text stream",
        b":0\r\n",
    );
    run(&mut last, "WATCH list set hash zset text stream", OK);
    pair.second.go_on();
    wait_for(&mut last, "GET mark", b"$4\r\nlate\r\n");
    check_all(&mut pair.replica, &CHANGED);
    check_all(&mut last, &CHANGED);
    run(&mut last, "MULTI", OK);
    run(&mut last, "EXEC", b"*-1\r\n");
}

#[test]
fn a_key_made_again_after_its_end_keeps_no_old_parts() {
    let mut pair = start_pair();
    pair.start_parts();
    wait_for(&mut pair.replica, "GET mark", b"$8\r\nexpiring\r\n");
    pair.second.pause();
    pair.change(&PART_CHANGES);
    sleep(LATE);
    pair.change(&[
        ("RPUSH list new", ":1\r\n"),
        ("SADD set new", ":1\r\n"),
        ("HSET hash new 1", ":1\r\n"),
        ("ZADD zset 1 new", ":1\r\n"),
        ("APPEND text new", ":3\r\n"),
        ("SET mark late", "+OK\r\n"),
    ]);
    pair.second.go_on();
    wait_for(&mut pair.replica, "GET mark", b"$4\r\nlate\r\n");
    let new = "*1\r\n$3\r\nnew\r\n";
    check_all(
        &mut pair.replica,
        &[
            ("LRANGE list 0 -1", new),
            ("SMEMBERS set", new),
            ("HKEYS hash", new),
            ("ZRANGE zset 0 -1", new),
            ("GET text", "$3\r\nnew\r\n"),
            ("EXISTS stream", ":0\r\n"),
            ("TTL list", ":-1\r\n"),
        ],
    );
}

#[test]
fn removals_transactions_and_scripts_arrive_late_in_order() {
    let mut pair = start_pair();
    let script =
        "EVAL return{redis.call('SADD',KEYS[1],'c'),redis.call('EXPIRE',KEYS[1],1000)} 1 set";
    let early = [
        ("RPUSH list a b", ":2\r\n"),
        ("PEXPIRE list 1000", ":1\r\n"),
        ("SADD set a b", ":2\r\n"),
        ("PEXPIRE set 1000", ":1\r\n"),
        ("HSET hash a 1 b 2", ":2\r\n"),
        ("PEXPIRE hash 1000", ":1\r\n"),
    ];
    let late = [
        ("RPUSH list c", ":3\r\n"),
        ("DEL list", ":1\r\n"),
        ("RPUSH list d", ":1\r\n"),
        ("PEXPIRE list 1000", ":1\r\n"),
        ("RPUSH list e", ":2\r\n"),
        ("PERSIST list", ":1\r\n"),
        (script, "*2\r\n:1\r\n:1\r\n"),
        ("MULTI", "+OK\r\n"),
        ("HSET hash c 3", "+QUEUED\r\n"),
        ("HDEL hash a", "+QUEUED\r\n"),
        ("EXPIRE hash 1000", "+QUEUED\r\n"),
        ("EXEC", "*3\r\n:1\r\n:1\r\n:1\r\n"),
    ];
    pair.change_late(&early, &late);
    check_all(
        &mut pair.replica,
        &[
            ("LRANGE list 0 -1", "*2\r\n$1\r\nd\r\n$1\r\ne\r\n"),
            ("SCARD set", ":3\r\n"),
            ("HKEYS hash", "*2\r\n$1\r\nb\r\n$1\r\nc\r\n"),
        ],
    );
}

#[test]
fn a_replica_with_changed_parts_becomes_a_primary() {
    let mut pair = start_pair();
    pair.start_parts();
    pair.change(&PART_CHANGES);
    pair.change(&[("EXPIRE list 1000", ":1\r\n"), ("SET mark last", "+OK\r\n")]);
    wait_for(&mut pair.replica, "GET mark", b"$4\r\nlast\r\n");
    pair.first.pause();
    sleep(LATE);
    run(&mut pair.replica, "REPLICAOF NO ONE", OK);
    check_all(&mut pair.replica, &CHANGED[..1]);
    run(&mut pair.replica, "SADD set new", b":1\r\n");
    run(&mut pair.replica, "SMEMBERS set", b"*1\r\n$3\r\nnew\r\n");
    wait_for(&mut pair.replica, "DBSIZE", b":3\r\n");
}
