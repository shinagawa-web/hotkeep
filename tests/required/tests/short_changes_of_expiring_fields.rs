use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const FIELDS: usize = 1000;
const MOST_SENT: usize = 1000;
const CHANGES: [(&str, &str); 14] = [
    ("HSET hash new 1", ":1\r\n"),
    ("HSET hash f1 2", ":0\r\n"),
    ("HSETNX hash other 1", ":1\r\n"),
    ("HDEL hash f2 other", ":2\r\n"),
    ("HINCRBY hash f3 5", ":6\r\n"),
    ("HINCRBYFLOAT hash f3 0.5", "$3\r\n6.5\r\n"),
    ("HEXPIRE hash 2000 FIELDS 2 f4 none", "*2\r\n:1\r\n:-2\r\n"),
    ("HPERSIST hash FIELDS 2 f4 f5", "*2\r\n:1\r\n:1\r\n"),
    ("HEXPIREAT hash 1 FIELDS 1 f6", "*1\r\n:2\r\n"),
    ("HSETEX hash EX 2000 FIELDS 1 f7 2", ":1\r\n"),
    ("HSETEX hash KEEPTTL FIELDS 1 f8 2", ":1\r\n"),
    ("HGETEX hash EX 2000 FIELDS 1 f9", "*1\r\n$1\r\n1\r\n"),
    ("HGETEX hash PERSIST FIELDS 1 f9", "*1\r\n$1\r\n1\r\n"),
    ("HGETDEL hash FIELDS 1 f9", "*1\r\n$1\r\n1\r\n"),
];

fn answer(connection: &mut Connection, words: &[&[u8]]) -> String {
    connection.send(&request(words));
    let (reply, _) = connection.receive_for(Duration::from_millis(20));
    String::from_utf8_lossy(&reply).into()
}

fn sent(connection: &mut Connection) -> usize {
    let information = answer(connection, &[b"INFO", b"replication"]);
    let mut lines = information.lines();
    let offset = lines.find_map(|line| line.strip_prefix("master_repl_offset:"));
    offset.and_then(|offset| offset.parse().ok()).unwrap()
}

fn wait_for(connection: &mut Connection, line: &str, wanted: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let deadline = Instant::now() + Duration::from_secs(10);
    while answer(connection, &words) != wanted {
        assert!(Instant::now() < deadline, "{line} does not give {wanted}");
    }
}

fn fill(primary: &mut Connection) {
    let names: Vec<_> = (0..FIELDS).map(|field| format!("f{field}")).collect();
    let pairs: Vec<_> = names.iter().map(|name| format!("{name} 1")).collect();
    let line = format!("HSET hash {}", pairs.join(" "));
    run(primary, &line, format!(":{FIELDS}\r\n").as_bytes());
    let line = format!("HEXPIRE hash 1000 FIELDS {FIELDS} {}", names.join(" "));
    let reply = format!("*{FIELDS}\r\n{}", ":1\r\n".repeat(FIELDS));
    run(primary, &line, reply.as_bytes());
}

#[test]
fn a_change_of_a_hash_with_expiring_fields_is_sent_in_a_short_form() {
    let (first, second) = (start_server(), start_server());
    let mut primary = first.connect("primary: ");
    let mut replica = second.connect("replica: ");
    let follow = format!("REPLICAOF 127.0.0.1 {}", first.port());
    run(&mut replica, &follow, OK);
    run(&mut primary, "SET mark started", OK);
    wait_for(&mut replica, "GET mark", "$7\r\nstarted\r\n");
    fill(&mut primary);
    for (line, reply) in CHANGES {
        let before = sent(&mut primary);
        run(&mut primary, line, reply.as_bytes());
        let length = sent(&mut primary) - before;
        assert!(length < MOST_SENT, "{line} sent {length} bytes");
    }
    run(&mut primary, "SET mark last", OK);
    wait_for(&mut replica, "GET mark", "$4\r\nlast\r\n");
    for connection in [&mut primary, &mut replica] {
        run(
            connection,
            "HMGET hash new f1 f2 f3 f6 f7 f8 f9",
            b"*8\r\n$1\r\n1\r\n$1\r\n2\r\n$-1\r\n$3\r\n6.5\r\n$-1\r\n$1\r\n2\r\n$1\r\n2\r\n$-1\r\n",
        );
        run(
            connection,
            "HTTL hash FIELDS 4 new f1 f4 f5",
            b"*4\r\n:-1\r\n:-1\r\n:-1\r\n:-1\r\n",
        );
        run(connection, "HLEN hash", b":998\r\n");
    }
    let line = "HPEXPIRETIME hash FIELDS 3 f3 f7 f8";
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let times = answer(&mut primary, &words);
    assert_eq!(answer(&mut replica, &words), times);
}
