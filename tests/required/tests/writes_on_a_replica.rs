use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, array, bulk, free_port, request, run};
use support::{start_server, start_server_with};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const NAMES: [&str; 2] = ["replica-read-only", "slave-read-only"];
const READ_ONLY: &[u8] = b"-READONLY You can't write against a read only replica.\r\n";
const WRITABLE: [&str; 2] = ["--replica-read-only", "no"];

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn info(connection: &mut Connection) -> String {
    connection.send(&request(&[b"INFO", b"replication"]));
    let length: usize = read_line(connection)[1..].parse().unwrap();
    String::from_utf8(connection.receive_exactly(length + 2)).unwrap()
}

fn wait_for(connection: &mut Connection, text: &str) {
    let start = Instant::now();
    loop {
        let info = info(connection);
        if info.contains(text) {
            return;
        }
        assert!(start.elapsed() < PATIENCE, "no {text} in {info}");
        sleep(PAUSE);
    }
}

fn wait_for_key(connection: &mut Connection, key: &str) {
    let start = Instant::now();
    loop {
        connection.send(&request(&[b"EXISTS", key.as_bytes()]));
        if read_line(connection) == ":1" {
            return;
        }
        assert!(start.elapsed() < PATIENCE, "no key {key}");
        sleep(PAUSE);
    }
}

fn follow(primary: &OwnServer, arguments: &[&str]) -> (OwnServer, Connection) {
    let port = primary.port().to_string();
    let first = ["--replicaof", "127.0.0.1", &port];
    let replica = start_server_with(&[&first, arguments].concat(), &[]);
    let mut connection = replica.connect("replica: ");
    wait_for(&mut connection, "master_link_status:up");
    (replica, connection)
}

fn expect(connection: &mut Connection, value: &str) {
    for name in NAMES {
        let line = format!("CONFIG GET {name}");
        run(connection, &line, &array(&[name, value]));
    }
}

#[test]
fn read_and_changed_by_both_names() {
    let server = start_server();
    let mut connection = server.connect("");
    expect(&mut connection, "yes");
    for (name, value) in [(NAMES[0], "no"), (NAMES[1], "yes"), (NAMES[1], "no")] {
        run(&mut connection, &format!("CONFIG SET {name} {value}"), OK);
        expect(&mut connection, value);
        let start = "-ERR CONFIG SET failed (possibly related to argument";
        let error = format!("{start} '{name}') - argument must be 'yes' or 'no'\r\n");
        let line = format!("CONFIG SET {name} maybe");
        run(&mut connection, &line, error.as_bytes());
    }
    run(
        &mut connection,
        "CONFIG INFO replica-read-only",
        b"*1\r\n*8\r\n$4\r\nname\r\n$17\r\nreplica-read-only\r\n$4\r\ntype\r\n$4\r\nbool\r\n\
          $5\r\nflags\r\n*1\r\n$5\r\ndebug\r\n$5\r\nalias\r\n$15\r\nslave-read-only\r\n",
    );
}

#[test]
fn from_the_file_and_back() {
    let file = format!("hotkeep-writes-on-a-replica-{}", free_port().unwrap());
    let path = std::env::temp_dir().join(file);
    fs::write(&path, "slave-read-only no\n").unwrap();
    let server = start_server_with(&[path.to_str().unwrap()], &[]);
    let mut connection = server.connect("");
    expect(&mut connection, "no");
    run(&mut connection, "CONFIG SET replica-read-only yes", OK);
    run(&mut connection, "CONFIG REWRITE", OK);
    let text = fs::read_to_string(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(text.lines().next(), Some("replica-read-only yes"));
}

#[test]
fn a_replica_takes_writes_until_it_is_told_not_to() {
    let primary = start_server();
    let mut first = primary.connect("primary: ");
    let (_replica, mut second) = follow(&primary, &WRITABLE);
    wait_for(&mut second, "\r\nslave_read_only:0\r\n");
    run(&mut second, "SET own 1", OK);
    run(&mut second, "GET own", &bulk(b"1"));
    second.send(&request(&[
        b"EVAL",
        b"return redis.call('incr', KEYS[1])",
        b"1",
        b"own",
    ]));
    second.expect_reply(b":2\r\n");
    run(&mut second, "MULTI", OK);
    run(&mut second, "INCR own", b"+QUEUED\r\n");
    run(&mut second, "EXEC", b"*1\r\n:3\r\n");
    run(&mut second, "SET min 1", OK);
    run(&mut second, "CONFIG SET min-replicas-to-write 1", OK);
    run(&mut second, "SET min 2", OK);
    run(&mut first, "SET theirs 1", OK);
    wait_for_key(&mut second, "theirs");
    run(&mut first, "EXISTS own min", b":0\r\n");
    run(&mut second, "CONFIG SET replica-read-only yes", OK);
    wait_for(&mut second, "\r\nslave_read_only:1\r\n");
    run(&mut second, "SET own 1", READ_ONLY);
    run(&mut second, "GET own", &bulk(b"3"));
}

#[test]
fn the_next_whole_copy_takes_the_writes_away() {
    let [primary, other] = [start_server(), start_server()];
    run(&mut other.connect("other: "), "SET of:other 1", OK);
    let (_replica, mut connection) = follow(&primary, &WRITABLE);
    run(&mut connection, "SET own 1", OK);
    let line = format!("REPLICAOF 127.0.0.1 {}", other.port());
    run(&mut connection, &line, OK);
    wait_for_key(&mut connection, "of:other");
    run(&mut connection, "GET own", MISSING);
}

#[test]
fn replicas_of_the_replica_do_not_get_the_writes() {
    let primary = start_server();
    let mut first = primary.connect("primary: ");
    let (replica, mut second) = follow(&primary, &WRITABLE);
    let (_last, mut third) = follow(&replica, &[]);
    wait_for(&mut second, "state=online");
    run(&mut second, "SET own 1", OK);
    run(&mut second, "SADD own:set a b", b":2\r\n");
    run(&mut first, "SET theirs 1", OK);
    wait_for_key(&mut third, "theirs");
    run(&mut third, "EXISTS own own:set", b":0\r\n");
    run(&mut second, "FLUSHALL", OK);
    run(&mut first, "SET more 1", OK);
    wait_for_key(&mut third, "more");
    run(&mut third, "EXISTS theirs more", b":2\r\n");
    run(&mut second, "EXISTS theirs more", b":1\r\n");
}

#[test]
fn keys_that_have_ended_are_written_again() {
    let primary = start_server();
    let (_replica, mut connection) = follow(&primary, &WRITABLE);
    run(&mut connection, "SET short 1 PX 30", OK);
    run(&mut primary.connect("primary: "), "SET theirs 1 PX 30", OK);
    sleep(Duration::from_millis(200));
    for key in ["short", "theirs"] {
        run(&mut connection, &format!("GET {key}"), MISSING);
        run(&mut connection, &format!("EXPIRE {key} 100"), b":0\r\n");
        run(&mut connection, &format!("SETNX {key} 2"), b":1\r\n");
        run(&mut connection, &format!("GET {key}"), &bulk(b"2"));
        run(&mut connection, &format!("TTL {key}"), b":-1\r\n");
    }
    run(&mut connection, "SET past 1", OK);
    run(&mut connection, "EXPIRE past -1", b":1\r\n");
    run(&mut connection, "EXISTS past", b":0\r\n");
}

#[test]
fn clients_wait_for_lists_on_a_replica() {
    let primary = start_server();
    let (replica, mut connection) = follow(&primary, &WRITABLE);
    let mut waiting = replica.connect("waiting: ");
    waiting.send(&request(&[b"BLPOP", b"list", b"10"]));
    sleep(Duration::from_millis(100));
    run(&mut connection, "RPUSH list a", b":1\r\n");
    waiting.expect_reply(&array(&["list", "a"]));
    waiting.send(&request(&[b"BLPOP", b"list", b"10"]));
    sleep(Duration::from_millis(100));
    run(&mut primary.connect("primary: "), "RPUSH list b", b":1\r\n");
    waiting.expect_reply(&array(&["list", "b"]));
}
