use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, array, free_port, request, run, set_many};
use support::{start_server, start_server_with};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const KEYS: usize = 1000;
const NAMES: [&str; 2] = ["replica-ignore-maxmemory", "slave-ignore-maxmemory"];
const LIMITED: [&str; 4] = ["--maxmemory-policy", "allkeys-lru", "--maxmemory", "1"];

fn count_keys(connection: &mut Connection) -> usize {
    connection.send(&request(&[b"DBSIZE"]));
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let line = String::from_utf8(line).unwrap();
    line[1..].trim_end().parse().unwrap()
}

fn wait_for_keys(connection: &mut Connection, count: usize) {
    let deadline = Instant::now() + PATIENCE;
    while count_keys(connection) != count {
        assert!(Instant::now() < deadline, "there are not {count} keys");
        sleep(PAUSE);
    }
}

fn follow(primary: &OwnServer, arguments: &[&str]) -> OwnServer {
    let port = primary.port().to_string();
    let first = ["--replicaof", "127.0.0.1", &port];
    start_server_with(&[&first, arguments].concat(), &[])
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
    for (name, value) in [(NAMES[0], "no"), (NAMES[1], "yes")] {
        run(&mut connection, &format!("CONFIG SET {name} {value}"), OK);
        expect(&mut connection, value);
        let start = "-ERR CONFIG SET failed (possibly related to argument";
        let error = format!("{start} '{name}') - argument must be 'yes' or 'no'\r\n");
        let line = format!("CONFIG SET {name} maybe");
        run(&mut connection, &line, error.as_bytes());
    }
}

#[test]
fn from_the_file_and_back() {
    let file = format!("hotkeep-limit-of-a-replica-{}", free_port().unwrap());
    let path = std::env::temp_dir().join(file);
    fs::write(&path, "slave-ignore-maxmemory no\n").unwrap();
    let server = start_server_with(&[path.to_str().unwrap()], &[]);
    let mut connection = server.connect("");
    expect(&mut connection, "no");
    run(
        &mut connection,
        "CONFIG SET replica-ignore-maxmemory yes",
        OK,
    );
    run(&mut connection, "CONFIG REWRITE", OK);
    let text = fs::read_to_string(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(text.lines().next(), Some("replica-ignore-maxmemory yes"));
}

#[test]
fn a_replica_removes_keys_of_its_own_accord() {
    let primary = start_server();
    let mut writer = primary.connect("primary: ");
    let replica = follow(&primary, &[]);
    let mut reader = replica.connect("replica: ");
    let last = follow(&replica, &[]);
    let mut third = last.connect("last: ");
    set_many(&mut writer, "key", 0..KEYS, 100);
    wait_for_keys(&mut reader, KEYS);
    wait_for_keys(&mut third, KEYS);
    run(&mut reader, "CONFIG SET maxmemory-policy allkeys-lru", OK);
    run(&mut reader, "CONFIG SET maxmemory 1", OK);
    sleep(Duration::from_millis(300));
    assert_eq!(count_keys(&mut reader), KEYS);
    run(&mut reader, "CONFIG SET replica-ignore-maxmemory no", OK);
    wait_for_keys(&mut reader, 0);
    run(&mut writer, "SET late 1", OK);
    wait_for_keys(&mut third, KEYS + 1);
    wait_for_keys(&mut reader, 0);
    assert_eq!(count_keys(&mut writer), KEYS + 1);
}

#[test]
fn a_whole_copy_is_cut_to_the_limit() {
    let primary = start_server();
    let mut writer = primary.connect("primary: ");
    set_many(&mut writer, "key", 0..KEYS, 100);
    let more = ["--replica-ignore-maxmemory", "no"];
    let replica = follow(&primary, &[&LIMITED[..], &more].concat());
    let last = follow(&primary, &LIMITED);
    wait_for_keys(&mut last.connect("last: "), KEYS);
    writer.send(&request(&[b"WAIT", b"2", b"10000"]));
    writer.expect_reply_within(b":2\r\n", PATIENCE);
    wait_for_keys(&mut replica.connect("replica: "), 0);
    assert_eq!(count_keys(&mut last.connect("last: ")), KEYS);
}
