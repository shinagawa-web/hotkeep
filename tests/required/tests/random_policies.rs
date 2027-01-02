use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, OwnServer, array, count_present, exchange, key, request, run, start_server,
    start_server_with,
};

const NEW: [&str; 3] = ["volatile-lfu", "volatile-random", "allkeys-random"];
const NO_FREQUENCY: &[u8] = b"-ERR An LFU maxmemory policy is not selected, access frequency not \
    tracked. Please note that when switching between policies at runtime LRU and LFU data will \
    take some time to adjust.\r\n";
const NO_IDLE_TIME: &[u8] = b"-ERR An LFU maxmemory policy is selected, idle time not tracked. \
    Please note that when switching between policies at runtime LRU and LFU data \
    will take some time to adjust.\r\n";
const OUT_OF_MEMORY: &[u8] = b"-OOM command not allowed when used memory > 'maxmemory'.\r\n";
const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(50);
const QUIET: usize = 6;
const BATCH: usize = 100;
const SIZE: usize = 1000;
const HALF: usize = 4000;
const READS: usize = 20;

fn start_with(rule: &str) -> (OwnServer, Connection) {
    let server = start_server();
    let mut connection = server.connect("");
    choose(&mut connection, rule);
    (server, connection)
}

fn choose(connection: &mut Connection, rule: &str) {
    let line = format!("CONFIG SET maxmemory-policy {rule}");
    run(connection, &line, OK);
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap()
}

fn size(connection: &mut Connection) -> usize {
    connection.send(&request(&[b"DBSIZE"]));
    read_line(connection)[1..].trim_end().parse().unwrap()
}

fn fill(connection: &mut Connection, name: &str, ends: bool) {
    let value = vec![b'v'; SIZE];
    for start in (0..HALF).step_by(BATCH) {
        let sets = (start..start + BATCH).map(|number| {
            let key = key(name, number);
            let words: [&[u8]; 5] = [b"SET", &key, &value, b"EX", b"3600"];
            request(&words[..if ends { 5 } else { 3 }])
        });
        let sets: Vec<_> = sets.collect();
        exchange(connection, &sets.concat(), &OK.repeat(BATCH));
    }
}

fn read_often(connection: &mut Connection, name: &str) {
    for start in (0..HALF).step_by(BATCH) {
        let read = |number| request(&[b"STRLEN", &key(name, number)]);
        let reads: Vec<_> = (start..start + BATCH).map(read).collect();
        let reads = reads.concat().repeat(READS);
        let reply = format!(":{SIZE}\r\n").repeat(BATCH * READS);
        exchange(connection, &reads, reply.as_bytes());
    }
}

/// Lowers the limit and waits until no more keys leave.
fn remove_some(connection: &mut Connection, limit: &str) {
    run(connection, &format!("CONFIG SET maxmemory {limit}"), OK);
    let deadline = Instant::now() + LIMIT;
    let (mut last, mut quiet) = (2 * HALF, 0);
    while last == 2 * HALF || quiet < QUIET {
        assert!(Instant::now() < deadline, "{last} keys are left");
        sleep(PAUSE);
        let found = size(connection);
        quiet = if found == last { quiet + 1 } else { 0 };
        last = found;
    }
}

fn gone(connection: &mut Connection, name: &str) -> usize {
    HALF - count_present(connection, name, 0..HALF)
}

#[test]
fn chosen_and_shown() {
    let (_server, mut connection) = start_with("noeviction");
    for rule in NEW {
        choose(&mut connection, &rule.to_uppercase());
        let shown = array(&["maxmemory-policy", rule]);
        run(&mut connection, "CONFIG GET maxmemory-policy", &shown);
    }
}

#[test]
fn chosen_at_the_start() {
    for rule in NEW {
        let server = start_server_with(&["--maxmemory-policy", rule], &[]);
        let shown = array(&["maxmemory-policy", rule]);
        let mut connection = server.connect("");
        run(&mut connection, "CONFIG GET maxmemory-policy", &shown);
    }
}

#[test]
fn frequency_and_idle_time() {
    let (_server, mut connection) = start_with("volatile-lfu");
    run(&mut connection, "SET key v", OK);
    run(&mut connection, "OBJECT IDLETIME key", NO_IDLE_TIME);
    run(&mut connection, "OBJECT FREQ key", b":5\r\n");
    choose(&mut connection, "allkeys-lfu");
    run(&mut connection, "OBJECT FREQ key", b":5\r\n");
    for rule in ["volatile-random", "allkeys-random"] {
        choose(&mut connection, rule);
        run(&mut connection, "SET key v", OK);
        run(&mut connection, "OBJECT FREQ key", NO_FREQUENCY);
        run(&mut connection, "OBJECT IDLETIME key", b":0\r\n");
    }
}

#[test]
fn any_key_may_leave() {
    let (_server, mut connection) = start_with("allkeys-random");
    fill(&mut connection, "old", false);
    sleep(Duration::from_millis(1200));
    fill(&mut connection, "new", false);
    read_often(&mut connection, "new");
    remove_some(&mut connection, "7mb");
    let (old, new) = (gone(&mut connection, "old"), gone(&mut connection, "new"));
    assert!(old + new > 400, "{old} and {new} are gone");
    assert!(4 * old.min(new) > old + new, "{old} and {new} are gone");
}

#[test]
fn any_key_with_an_expiry_may_leave() {
    let (_server, mut connection) = start_with("volatile-random");
    fill(&mut connection, "lasting", false);
    fill(&mut connection, "ending", true);
    remove_some(&mut connection, "7mb");
    assert_eq!(gone(&mut connection, "lasting"), 0);
    let ending = gone(&mut connection, "ending");
    assert!(ending > 200, "{ending} are gone");
}

#[test]
fn keys_with_an_expiry_that_are_used_rarely_leave() {
    let (_server, mut connection) = start_with("volatile-lfu");
    fill(&mut connection, "rare", true);
    fill(&mut connection, "busy", true);
    run(&mut connection, "SET lasting v", OK);
    read_often(&mut connection, "busy");
    remove_some(&mut connection, "7mb");
    let (rare, busy) = (gone(&mut connection, "rare"), gone(&mut connection, "busy"));
    assert!(rare > 300 && rare > 3 * busy, "{rare} and {busy} are gone");
    run(&mut connection, "GET lasting", b"$1\r\nv\r\n");
}

#[test]
fn writes_are_refused_without_a_key_that_may_leave() {
    for rule in ["volatile-lfu", "volatile-random"] {
        let (_server, mut connection) = start_with(rule);
        run(&mut connection, "SET lasting v", OK);
        run(&mut connection, "CONFIG SET maxmemory 1", OK);
        run(&mut connection, "SET other v", OUT_OF_MEMORY);
        run(&mut connection, "GET lasting", b"$1\r\nv\r\n");
    }
}
