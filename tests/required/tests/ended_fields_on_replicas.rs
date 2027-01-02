use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server_with};

const ENDED: Duration = Duration::from_millis(50);
const LIMIT: Duration = Duration::from_secs(10);
const PONG: &[u8] = b"+PONG\r\n";
const SIZES: [usize; 2] = [3, 600];
const WRITES: [(&str, &str, usize); 19] = [
    ("HSET {} f0 9", ":1\r\n", 0),
    ("HSET {} last 9", ":0\r\n", 0),
    ("HSETNX {} f0 9", ":1\r\n", 0),
    ("HINCRBY {} f0 3", ":3\r\n", 0),
    ("HINCRBY {} timed 3", ":8\r\n", 0),
    ("HINCRBYFLOAT {} f0 1.5", "$3\r\n1.5\r\n", 0),
    ("HSETEX {} EX 1000 FIELDS 2 f0 9 last 9", ":1\r\n", 0),
    ("HSETEX {} FIELDS 2 f0 9 timed 9", ":1\r\n", 0),
    ("HSETEX {} KEEPTTL FIELDS 1 f0 9", ":1\r\n", 0),
    ("HSETEX {} KEEPTTL FIELDS 1 timed 9", ":1\r\n", 0),
    ("HSETEX {} KEEPTTL FIELDS 2 f0 9 timed 9", ":1\r\n", 0),
    ("HSETEX {} PXAT 1 FIELDS 1 f0 9", ":1\r\n", 1),
    ("HDEL {} f0 last", ":1\r\n", 1),
    ("HGETDEL {} FIELDS 2 f0 last", "*2\r\n$-1\r\n$1\r\n5\r\n", 1),
    (
        "HGETEX {} EX 1000 FIELDS 2 f0 last",
        "*2\r\n$-1\r\n$1\r\n5\r\n",
        0,
    ),
    (
        "HGETEX {} PERSIST FIELDS 2 f0 timed",
        "*2\r\n$-1\r\n$1\r\n5\r\n",
        0,
    ),
    (
        "HGETEX {} PXAT 1 FIELDS 2 f0 last",
        "*2\r\n$-1\r\n$1\r\n5\r\n",
        1,
    ),
    ("HPERSIST {} FIELDS 2 f0 timed", "*2\r\n:-2\r\n:1\r\n", 0),
    ("HEXPIRE {} 1000 FIELDS 2 f0 last", "*2\r\n:-2\r\n:1\r\n", 0),
];

fn fill(connection: &mut Connection, key: &str, ended: usize) {
    let names: Vec<_> = (0..ended).map(|field| format!("f{field}")).collect();
    let pairs = names.join(" 5 ");
    let line = format!("HSET {key} last 5 timed 5 {pairs} 5");
    run(connection, &line, format!(":{}\r\n", ended + 2).as_bytes());
    let line = format!("HEXPIRE {key} 1000 FIELDS 1 timed");
    run(connection, &line, b"*1\r\n:1\r\n");
    let line = format!("HPEXPIRE {key} 1 FIELDS {ended} {}", names.join(" "));
    let reply = format!("*{ended}\r\n{}", ":1\r\n".repeat(ended));
    run(connection, &line, reply.as_bytes());
}

fn answer(connection: &mut Connection, line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&[request(&words), request(&[b"PING"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(PONG) {
        reply.extend(connection.receive_exactly(1));
    }
    reply.truncate(reply.len() - PONG.len());
    reply
}

fn wait_for_mark(primary: &mut Connection, replica: &mut Connection, mark: &str) {
    run(primary, &format!("SET mark {mark}"), OK);
    let wanted = format!("${}\r\n{mark}\r\n", mark.len());
    let start = Instant::now();
    while answer(replica, "GET mark") != wanted.as_bytes() {
        assert!(start.elapsed() < LIMIT, "{mark} never comes");
    }
}

#[test]
fn a_replica_has_the_same_fields_after_writes_to_ended_fields() {
    let options = ["--enable-debug-command", "yes"];
    let (first, second) = (
        start_server_with(&options, &[]),
        start_server_with(&options, &[]),
    );
    let mut primary = first.connect("primary: ");
    let mut replica = second.connect("replica: ");
    run(&mut primary, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    let follow = format!("REPLICAOF 127.0.0.1 {}", first.port());
    run(&mut replica, &follow, OK);
    wait_for_mark(&mut primary, &mut replica, "started");
    for ended in SIZES {
        let key = |number| format!("hash-{ended}-{number}");
        for number in 0..WRITES.len() {
            fill(&mut primary, &key(number), ended);
        }
        sleep(ENDED);
        for (number, (line, reply, _)) in WRITES.iter().enumerate() {
            let line = line.replace("{}", &key(number));
            run(&mut primary, &line, reply.as_bytes());
        }
        wait_for_mark(&mut primary, &mut replica, &format!("written-{ended}"));
        for (number, (line, _, removed)) in WRITES.iter().enumerate() {
            let length = format!(":{}\r\n", ended + 2 - removed);
            let key = key(number);
            for connection in [&mut primary, &mut replica] {
                run(connection, &format!("HLEN {key}"), length.as_bytes());
            }
            for read in [
                "HMGET {} f0 f1 timed last",
                "HPEXPIRETIME {} FIELDS 3 f0 timed last",
            ] {
                let read = read.replace("{}", &key);
                let wanted = answer(&mut primary, &read);
                assert_eq!(answer(&mut replica, &read), wanted, "{line}: {read}");
            }
        }
    }
}
