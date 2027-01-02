use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_server, start_server_with};

/// The fields end 2 seconds after the change that comes before this wait.
const LATE: Duration = Duration::from_millis(2100);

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
    let first = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let second = start_server();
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
}

const HASHES: [(&str, usize); 2] = [("small", 3), ("large", 300)];

impl Pair {
    fn mark(&mut self, name: &str) {
        self.change(&[(&format!("SET mark {name}"), "+OK\r\n")]);
    }

    fn follow_mark(&mut self, name: &str) {
        self.mark(name);
        let wanted = format!("${}\r\n{name}\r\n", name.len());
        wait_for(&mut self.replica, "GET mark", wanted.as_bytes());
    }

    fn fill(&mut self, key: &str, count: usize, time: usize) {
        let names: Vec<_> = (0..count).map(|field| format!("f{field}")).collect();
        let pairs: Vec<_> = names.iter().map(|name| format!("{name} 1")).collect();
        let line = format!("HSET {key} kept 1 {}", pairs.join(" "));
        self.change(&[(&line, &format!(":{}\r\n", count + 1))]);
        let line = format!("HPEXPIRE {key} {time} FIELDS {count} {}", names.join(" "));
        let reply = format!("*{count}\r\n{}", ":1\r\n".repeat(count));
        self.change(&[(&line, &reply)]);
    }

    fn fill_all(&mut self) {
        for (key, count) in HASHES {
            self.fill(key, count, 2000);
        }
    }

    fn change_all(&mut self, lines: &[(&str, &str)]) {
        for (key, _) in HASHES {
            for (line, reply) in lines {
                self.change(&[(&line.replace("hash", key), reply)]);
            }
        }
    }
}

fn check_all(connection: &mut Connection, lines: &[(&str, &str)]) {
    for (key, _) in HASHES {
        for (line, reply) in lines {
            run(connection, &line.replace("hash", key), reply.as_bytes());
        }
    }
}

const EXTENDED: [(&str, &str); 8] = [
    ("HINCRBY hash f0 5", ":6\r\n"),
    ("HEXPIRE hash 1000 FIELDS 1 f0", "*1\r\n:1\r\n"),
    ("HSET hash f1 2", ":0\r\n"),
    ("HPERSIST hash FIELDS 1 f2", "*1\r\n:1\r\n"),
    ("HSETEX hash EX 1000 FIELDS 1 new 1", ":1\r\n"),
    ("HSETEX hash PXAT 1 FIELDS 1 kept 1", ":1\r\n"),
    ("HSETEX hash FIELDS 1 other 1", ":1\r\n"),
    ("HGETEX hash PERSIST FIELDS 1 new", "*1\r\n$1\r\n1\r\n"),
];
const KEPT: [(&str, &str); 2] = [
    (
        "HMGET hash f0 f1 f2 new other kept",
        "*6\r\n$1\r\n6\r\n$1\r\n2\r\n$1\r\n1\r\n$1\r\n1\r\n$1\r\n1\r\n$-1\r\n",
    ),
    (
        "HTTL hash FIELDS 3 f1 f2 new",
        "*3\r\n:-1\r\n:-1\r\n:-1\r\n",
    ),
];

#[test]
fn changes_before_the_end_of_fields_arrive_late() {
    let mut pair = start_pair();
    let third = start_server();
    let mut last = third.connect("last: ");
    let follow = format!("REPLICAOF 127.0.0.1 {}", pair.second.port());
    run(&mut last, &follow, OK);
    pair.mark("third");
    wait_for(&mut last, "GET mark", b"$5\r\nthird\r\n");
    pair.fill_all();
    pair.mark("filled");
    wait_for(&mut last, "GET mark", b"$6\r\nfilled\r\n");
    pair.second.pause();
    pair.change_all(&EXTENDED);
    sleep(LATE);
    pair.mark("late");
    pair.second.go_on();
    wait_for(&mut last, "GET mark", b"$4\r\nlate\r\n");
    for connection in [&mut pair.primary, &mut pair.replica, &mut last] {
        check_all(connection, &KEPT);
        for (key, _) in HASHES {
            wait_for(connection, &format!("HLEN {key}"), b":5\r\n");
        }
    }
}

#[test]
fn ended_fields_leave_a_replica() {
    let mut pair = start_pair();
    pair.fill_all();
    pair.follow_mark("filled");
    pair.change(&[("HSET whole a 1 b 2", ":2\r\n")]);
    pair.change(&[("HPEXPIRE whole 300 FIELDS 2 a b", "*2\r\n:1\r\n:1\r\n")]);
    for (key, _) in HASHES {
        wait_for(&mut pair.replica, &format!("HLEN {key}"), b":1\r\n");
        let kept = b"*2\r\n$4\r\nkept\r\n$1\r\n1\r\n";
        run(&mut pair.replica, &format!("HGETALL {key}"), kept);
    }
    wait_for(&mut pair.replica, "EXISTS whole", b":0\r\n");
    wait_for(&mut pair.replica, "DBSIZE", b":3\r\n");
}

#[test]
fn a_replica_counts_ended_fields_until_its_primary_removes_them() {
    let mut pair = start_pair();
    pair.fill_all();
    pair.follow_mark("filled");
    pair.first.pause();
    sleep(LATE);
    let kept = "*2\r\n$4\r\nkept\r\n$1\r\n1\r\n";
    check_all(&mut pair.replica, &[("HGETALL hash", kept)]);
    for (key, count) in HASHES {
        let count = format!(":{}\r\n", count + 1);
        run(&mut pair.replica, &format!("HLEN {key}"), count.as_bytes());
    }
    run(&mut pair.replica, "WATCH small large", OK);
    pair.first.go_on();
    for (key, _) in HASHES {
        wait_for(&mut pair.replica, &format!("HLEN {key}"), b":1\r\n");
    }
    run(&mut pair.replica, "MULTI", OK);
    run(&mut pair.replica, "EXEC", b"*-1\r\n");
}

#[test]
fn fields_made_again_after_their_end_arrive_on_a_replica() {
    let mut pair = start_pair();
    pair.change(&[("DEBUG SET-ACTIVE-EXPIRE 0", "+OK\r\n")]);
    pair.fill_all();
    pair.change(&[("HSET whole a 1 b 2", ":2\r\n")]);
    pair.change(&[("HPEXPIRE whole 2000 FIELDS 2 a b", "*2\r\n:1\r\n:1\r\n")]);
    pair.follow_mark("filled");
    sleep(LATE);
    pair.change_all(&[
        ("HSETNX hash f0 2", ":1\r\n"),
        ("HINCRBY hash f1 7", ":7\r\n"),
        ("MULTI", "+OK\r\n"),
        ("HSETEX hash KEEPTTL FIELDS 1 f2 3", "+QUEUED\r\n"),
        ("HDEL hash kept", "+QUEUED\r\n"),
        ("EXEC", "*2\r\n:1\r\n:1\r\n"),
    ]);
    pair.change(&[("HSET whole c 3", ":1\r\n")]);
    pair.follow_mark("again");
    let lines = [
        (
            "HMGET hash f0 f1 f2 kept",
            "*4\r\n$1\r\n2\r\n$1\r\n7\r\n$1\r\n3\r\n$-1\r\n",
        ),
        ("HTTL hash FIELDS 3 f0 f1 f2", "*3\r\n:-1\r\n:-1\r\n:-1\r\n"),
    ];
    check_all(&mut pair.replica, &lines);
    let whole = b"*2\r\n$1\r\nc\r\n$1\r\n3\r\n";
    run(&mut pair.replica, "HGETALL whole", whole);
}

#[test]
fn moved_hashes_and_scripts_with_ended_fields_arrive_late() {
    let mut pair = start_pair();
    pair.fill_all();
    pair.follow_mark("filled");
    pair.second.pause();
    let script = "EVAL return{redis.call('HINCRBY',KEYS[1],'f0',1),\
        redis.call('HPERSIST',KEYS[1],'FIELDS',1,'f0')} 1 hash";
    pair.change_all(&[
        (script, "*2\r\n:2\r\n*1\r\n:1\r\n"),
        ("COPY hash copy-hash", ":1\r\n"),
        ("RENAME hash moved-hash", "+OK\r\n"),
        ("HSET moved-hash f1 5", ":0\r\n"),
    ]);
    sleep(LATE);
    pair.mark("late");
    pair.second.go_on();
    wait_for(&mut pair.replica, "GET mark", b"$4\r\nlate\r\n");
    let fields = "*3\r\n$1\r\n2\r\n$1\r\n5\r\n$1\r\n1\r\n";
    let lines = [
        ("EXISTS hash", ":0\r\n"),
        ("HMGET moved-hash f0 f1 kept", fields),
        ("HMGET copy-hash f0 f1", "*2\r\n$1\r\n2\r\n$-1\r\n"),
    ];
    check_all(&mut pair.replica, &lines);
}

#[test]
fn a_replica_that_becomes_a_primary_removes_ended_fields() {
    let mut pair = start_pair();
    pair.fill_all();
    pair.follow_mark("filled");
    pair.first.pause();
    sleep(LATE);
    run(&mut pair.replica, "REPLICAOF NO ONE", OK);
    check_all(&mut pair.replica, &[("HSETNX hash f0 2", ":1\r\n")]);
    for (key, _) in HASHES {
        wait_for(&mut pair.replica, &format!("HLEN {key}"), b":2\r\n");
    }
}
