use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, request, run, start_server};

const LATE: Duration = Duration::from_millis(1500);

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
