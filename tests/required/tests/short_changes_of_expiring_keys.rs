use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const ITEMS: usize = 1000;
const MOST_SENT: usize = 1000;
const KEYS: [(&str, &str, &str); 4] = [
    ("RPUSH", "list", ""),
    ("SADD", "set", ""),
    ("HSET", "hash", "1"),
    ("ZADD", "zset", "1"),
];
const CHANGES: [&str; 9] = [
    "RPUSH list one-more",
    "LPOP list",
    "SADD set one-more",
    "SPOP set",
    "HSET hash one-more 1",
    "HINCRBY hash one-more 5",
    "ZADD zset 1 one-more",
    "XADD stream MAXLEN 1000 * a 1",
    "HEXPIRE hash 1000 FIELDS 1 one-more",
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

fn fill(primary: &mut Connection) {
    for (name, key, value) in KEYS {
        let items: Vec<_> = (0..ITEMS).map(|item| format!("item-{item}")).collect();
        let mut words = vec![name.as_bytes(), key.as_bytes()];
        for item in &items {
            let is_score = name == "ZADD";
            let pair = [item.as_str(), value];
            let pair = if is_score { [value, item] } else { pair };
            words.extend(
                pair.iter()
                    .filter(|word| !word.is_empty())
                    .map(|word| word.as_bytes()),
            );
        }
        run_words(primary, &words);
    }
    for _ in 0..ITEMS {
        run_words(primary, &[b"XADD", b"stream", b"*", b"a", b"1"]);
    }
    for key in ["list", "set", "hash", "zset", "stream"] {
        run(primary, &format!("EXPIRE {key} 1000"), b":1\r\n");
    }
}

fn run_words(primary: &mut Connection, words: &[&[u8]]) {
    primary.send(&request(words));
    primary.send(&request(&[b"ECHO", b"done"]));
    let mut reply = Vec::new();
    while !reply.ends_with(b"$4\r\ndone\r\n") {
        reply.extend(primary.receive_exactly(1));
    }
}

#[test]
fn a_change_of_a_part_of_an_expiring_key_is_sent_in_a_short_form() {
    let (first, second) = (start_server(), start_server());
    let mut primary = first.connect("primary: ");
    let mut replica = second.connect("replica: ");
    let follow = format!("REPLICAOF 127.0.0.1 {}", first.port());
    run(&mut replica, &follow, OK);
    run(&mut primary, "SET mark started", OK);
    let deadline = Instant::now() + Duration::from_secs(10);
    while answer(&mut replica, &[b"GET", b"mark"]) != "$7\r\nstarted\r\n" {
        assert!(Instant::now() < deadline, "the replica did not start");
    }
    fill(&mut primary);
    for line in CHANGES {
        let before = sent(&mut primary);
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        run_words(&mut primary, &words);
        let length = sent(&mut primary) - before;
        assert!(length < MOST_SENT, "{line} sent {length} bytes");
    }
}
