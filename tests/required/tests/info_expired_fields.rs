use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server_with};

const ENDED: Duration = Duration::from_millis(30);
const LIMIT: Duration = Duration::from_secs(20);
const PONG: &[u8] = b"+PONG\r\n";
const SIZES: [usize; 2] = [0, 600];
const WRITES: [(&str, u64); 25] = [
    ("HDEL h a", 0),
    ("HGET h a", 0),
    ("HGETDEL h FIELDS 2 a live", 0),
    ("HPERSIST h FIELDS 1 a", 0),
    ("HEXPIRE h 100 FIELDS 2 a live", 0),
    ("HSET h a 2", 1),
    ("HSET h a 2 b 3 a 4", 2),
    ("HSET h live 2 new 3", 0),
    ("HMSET h a 1", 1),
    ("HSETNX h a 1", 1),
    ("HINCRBY h a 1", 1),
    ("HINCRBY h live 1", 0),
    ("HINCRBYFLOAT h a 1", 1),
    ("HEXPIRE h 0 FIELDS 2 a live", 1),
    ("HPEXPIREAT h 1 FIELDS 2 a live", 1),
    ("HGETEX h EX 0 FIELDS 2 a live", 1),
    ("HGETEX h PXAT 1 FIELDS 2 live live", 1),
    ("HSETEX h EX 100 FIELDS 2 a 3 live 3", 1),
    ("HSETEX h KEEPTTL FIELDS 1 a 3", 1),
    ("HSETEX h PXAT 1 FIELDS 3 a 1 live 1 new 1", 3),
    ("HSETEX h PXAT 1 FIELDS 2 live 1 live 1", 2),
    ("HSETEX h PXAT 1 FXX FIELDS 2 a 1 live 1", 0),
    ("HSETEX none PXAT 1 FIELDS 2 a 1 b 1", 2),
    ("HSETEX none XX PXAT 1 FIELDS 2 a 1 b 1", 0),
    ("SET h 1", 0),
];
const WRITES_WITHOUT_LIVE: [(&str, u64); 6] = [
    ("DEL h", 0),
    ("UNLINK h", 0),
    ("SET h 1", 0),
    ("HDEL h a b", 0),
    ("HSET h a 1 b 1", 2),
    ("HSETEX h PXAT 1 FIELDS 1 a 1", 1),
];

fn answer(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&[request(&words), request(&[b"PING"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(PONG) {
        reply.extend(connection.receive_exactly(1));
    }
    String::from_utf8_lossy(&reply).into()
}

fn count(connection: &mut Connection, name: &str) -> u64 {
    let text = answer(connection, "INFO stats");
    let mut fields = text.lines().filter_map(|line| line.split_once(':'));
    let found = fields.find(|(field, _)| *field == name);
    found
        .unwrap_or_else(|| panic!("INFO has no {name}"))
        .1
        .parse()
        .unwrap()
}

fn expect(connection: &mut Connection, wanted: u64, line: &str) {
    assert_eq!(count(connection, "expired_fields"), wanted, "after {line}");
}

fn wait_for(connection: &mut Connection, name: &str, wanted: u64) {
    let start = Instant::now();
    while count(connection, name) != wanted {
        let found = count(connection, name);
        assert!(start.elapsed() < LIMIT, "{name} is {found}, not {wanted}");
        sleep(ENDED);
    }
}

fn fill(connection: &mut Connection, live: bool, more: usize) {
    answer(connection, "DEL h");
    answer(connection, "HSET h a 1 b 2");
    if live {
        answer(connection, "HSET h live 3");
    }
    for field in 0..more {
        answer(connection, &format!("HSET h more{field} 1"));
    }
    let times = "HPEXPIRE h 10 FIELDS 2 a b";
    run(connection, times, b"*2\r\n:1\r\n:1\r\n");
    sleep(ENDED);
    run(connection, "CONFIG RESETSTAT", OK);
}

#[test]
fn writes_count_the_ended_fields_they_replace_and_the_fields_they_end() {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let connection = &mut server.connect("writes");
    run(connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    for more in SIZES {
        for (line, wanted) in WRITES {
            fill(connection, true, more);
            answer(connection, line);
            expect(connection, wanted, line);
        }
    }
}

#[test]
fn writes_on_a_hash_with_only_ended_fields() {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let connection = &mut server.connect("writes");
    run(connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    for (line, wanted) in WRITES_WITHOUT_LIVE {
        fill(connection, false, 0);
        answer(connection, line);
        expect(connection, wanted, line);
    }
}

#[test]
fn fields_that_end_by_themselves_are_counted() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("fields");
    let mut ended = 0;
    for (key, live, count) in [("some", true, 3), ("all", false, 4), ("many", true, 700)] {
        for field in 0..count {
            answer(connection, &format!("HSET {key} f{field} 1"));
        }
        if live {
            answer(connection, &format!("HSET {key} live 1"));
        }
        let names: Vec<_> = (0..count).map(|field| format!("f{field}")).collect();
        let names = names.join(" ");
        let line = format!("HPEXPIRE {key} 10 FIELDS {count} {names}");
        answer(connection, &line);
        ended += count;
        wait_for(connection, "expired_fields", ended);
        run(
            connection,
            &format!("EXISTS {key}"),
            format!(":{}\r\n", u8::from(live)).as_bytes(),
        );
    }
    expect(connection, ended, "the end of all fields");
    assert_eq!(count(connection, "expired_keys"), 0);
    run(connection, "CONFIG RESETSTAT", OK);
    expect(connection, 0, "CONFIG RESETSTAT");
}

#[test]
fn a_key_that_ends_first_does_not_count_its_fields() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("key");
    run(connection, "HSET h a 1 b 2", b":2\r\n");
    run(connection, "HPEXPIRE h 400 FIELDS 1 a", b"*1\r\n:1\r\n");
    run(connection, "PEXPIRE h 10", b":1\r\n");
    wait_for(connection, "expired_keys", 1);
    sleep(Duration::from_millis(500));
    expect(connection, 0, "the end of the key");
}

#[test]
fn a_replica_does_not_count_what_its_primary_counts() {
    let server = start_server_with(&[], &[]);
    let port = server.port().to_string();
    let replica = start_server_with(&["--replicaof", "127.0.0.1", &port], &[]);
    let connection = &mut server.connect("primary");
    let follower = &mut replica.connect("replica");
    let start = Instant::now();
    while !answer(follower, "INFO replication").contains("master_link_status:up") {
        assert!(start.elapsed() < LIMIT, "no link");
        sleep(ENDED);
    }
    run(connection, "HSET h a 1 b 2 live 3", b":3\r\n");
    run(connection, "HPEXPIRE h 10 FIELDS 1 a", b"*1\r\n:1\r\n");
    wait_for(connection, "expired_fields", 1);
    run(connection, "HPEXPIREAT h 1 FIELDS 1 b", b"*1\r\n:2\r\n");
    run(connection, "HSETEX h PXAT 1 FIELDS 1 live 1", b":1\r\n");
    run(connection, "SET mark 1", OK);
    let start = Instant::now();
    while !answer(follower, "GET mark").contains("$1") {
        assert!(start.elapsed() < LIMIT, "no mark");
        sleep(ENDED);
    }
    run(follower, "EXISTS h", b":0\r\n");
    expect(connection, 3, "the writes of the primary");
    expect(follower, 0, "the writes of the primary");
}
