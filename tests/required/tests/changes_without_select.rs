use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const CHANGES: usize = 1000;

fn ask(connection: &mut Connection, words: &[&[u8]]) -> String {
    connection.send(&request(words));
    let (reply, _) = connection.receive_for(Duration::from_millis(50));
    String::from_utf8_lossy(&reply).into()
}

fn sent(connection: &mut Connection) -> usize {
    let reply = ask(connection, &[b"INFO", b"replication"]);
    let mut lines = reply.lines();
    let offset = lines.find_map(|line| line.strip_prefix("master_repl_offset:"));
    offset.unwrap().parse().unwrap()
}

#[test]
fn changes_in_the_same_database_are_sent_without_it() {
    let [first, second] = [(); 2].map(|()| start_server());
    let mut primary = first.connect("primary: ");
    let mut replica = second.connect("replica: ");
    let follow = format!("REPLICAOF 127.0.0.1 {}", first.port());
    run(&mut replica, &follow, OK);
    run(&mut primary, "HSET hash a 1", b":1\r\n");
    let deadline = Instant::now() + Duration::from_secs(10);
    while ask(&mut replica, &[b"HGET", b"hash", b"a"]) != "$1\r\n1\r\n" {
        assert!(Instant::now() < deadline, "the replica has no copy");
    }
    let before = sent(&mut primary);
    for _ in 0..CHANGES {
        run(&mut primary, "HSET hash a 1", b":0\r\n");
    }
    let length = request(&[b"HSET", b"hash", b"a", b"1"]).len();
    let sent = sent(&mut primary) - before;
    let most = CHANGES * (length + 5);
    assert!(sent < most, "{sent} bytes for {CHANGES} changes");
}
