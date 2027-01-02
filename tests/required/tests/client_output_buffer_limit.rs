use std::fs;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, OwnServer, array, free_port, request, run, start_server, start_server_with,
};

const NAME: &str = "client-output-buffer-limit";
const LIMIT: Duration = Duration::from_secs(10);
const SHORT: Duration = Duration::from_millis(1500);
const MESSAGE: usize = 5000;
const PART: usize = 100;
const MANY: usize = 4000;
const START: &str = "normal 0 0 0 slave 268435456 67108864 60 pubsub 33554432 8388608 60";
const SUBSCRIBED: &[u8] = b"*3\r\n$9\r\nsubscribe\r\n$3\r\none\r\n:1\r\n";

fn set_limit(connection: &mut Connection, limit: &str) {
    connection.send(&request(&[
        b"CONFIG",
        b"SET",
        NAME.as_bytes(),
        limit.as_bytes(),
    ]));
    connection.expect_reply(OK);
}

fn expect_limit(connection: &mut Connection, limit: &str) {
    run(
        connection,
        &format!("CONFIG GET {NAME}"),
        &array(&[NAME, limit]),
    );
}

fn start_with_limit(limit: &str) -> (OwnServer, Connection) {
    let server = start_server();
    let mut connection = server.connect("asker: ");
    set_limit(&mut connection, limit);
    (server, connection)
}

fn show(connection: &mut Connection, section: &str) -> String {
    connection.send(&request(&[b"INFO", section.as_bytes()]));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn is_valkey(connection: &mut Connection) -> bool {
    show(connection, "server").contains("server_name:valkey")
}

fn count_closed(connection: &mut Connection) -> u64 {
    let text = show(connection, "stats");
    let mut lines = text.lines();
    let count =
        lines.find_map(|line| line.strip_prefix("client_output_buffer_limit_disconnections:"));
    count.expect(&text).parse().unwrap()
}

fn wait_for_count(connection: &mut Connection, count: u64) {
    let deadline = Instant::now() + LIMIT;
    while count_closed(connection) != count {
        assert!(Instant::now() < deadline, "not {count} closed clients");
        sleep(Duration::from_millis(20));
    }
}

fn expect_end(client: &mut Connection) -> usize {
    let mut length = 0;
    loop {
        let (received, closed) = client.receive_for(LIMIT);
        length += received.len();
        if closed {
            return length;
        }
        assert!(!received.is_empty(), "the connection is still open");
    }
}

fn subscribe(server: &OwnServer) -> Connection {
    let mut client = server.connect("subscriber: ");
    run(&mut client, "SUBSCRIBE one", SUBSCRIBED);
    client
}

fn publish(connection: &mut Connection, count: usize) {
    let one = request(&[b"PUBLISH", b"one", &[b'x'; MESSAGE]]);
    for _ in 0..count / PART {
        connection.send(&one.repeat(PART));
        connection.receive_exactly(PART * b":1\r\n".len());
    }
}

fn fill_list(connection: &mut Connection) {
    let item = [b'x'; MESSAGE];
    let words: Vec<&[u8]> = [b"RPUSH".as_slice(), b"list"]
        .into_iter()
        .chain([&item[..]; PART])
        .collect();
    for number in 1..=MANY / PART {
        connection.send(&request(&words));
        connection.expect_reply(format!(":{}\r\n", number * PART).as_bytes());
    }
}

#[test]
fn the_limits_at_the_start() {
    let server = start_server();
    let connection = &mut server.connect("");
    assert_eq!(count_closed(connection), 0);
    let limit = match is_valkey(connection) {
        true => START.replace("normal 0", "normal 67108864"),
        false => START
            .replace("67108864 60", "0 0")
            .replace("8388608 60", "0 0"),
    };
    expect_limit(connection, &limit);
}

#[test]
fn new_limits_are_shown() {
    let (_server, mut connection) = start_with_limit(START);
    for (limit, shown) in [
        ("", START),
        (
            "normal 1 2 3",
            "normal 1 2 3 slave 268435456 67108864 60 pubsub 33554432 8388608 60",
        ),
        (
            "normal 1mb 2MB 3 pubsub 1 2 3",
            "normal 1048576 2097152 3 slave 268435456 67108864 60 pubsub 1 2 3",
        ),
        (
            "SLAVE 5 6 7",
            "normal 1048576 2097152 3 slave 5 6 7 pubsub 1 2 3",
        ),
        (
            "replica 0 0 0",
            "normal 1048576 2097152 3 slave 0 0 0 pubsub 1 2 3",
        ),
        (
            "normal 1k 1kb 1 normal 2 2 2147483647",
            "normal 2 2 2147483647 slave 0 0 0 pubsub 1 2 3",
        ),
        (
            "normal 18446744073709551615 0 0",
            "normal 18446744073709551615 0 0 slave 0 0 0 pubsub 1 2 3",
        ),
    ] {
        set_limit(&mut connection, limit);
        expect_limit(&mut connection, shown);
    }
}

#[test]
fn values_that_are_refused() {
    let (_server, mut connection) = start_with_limit(START);
    let count = "Wrong number of arguments in buffer limit configuration.";
    let class = "Invalid client class specified in buffer limit configuration.";
    let number = "Error in hard, soft or soft_seconds setting in buffer limit configuration.";
    for (value, reason) in [
        ("abc", count),
        ("normal", count),
        ("normal 1 2", count),
        ("normal 1 1 1 2", count),
        ("normal  5 5 5", count),
        ("primary 1 2 3", class),
        ("master 1 2 3", class),
        ("normal 1 1 1 other 1 1 1", class),
        ("normal -1 0 0", number),
        ("normal 1 1 -1", number),
        ("normal 1 1 x", number),
        ("normal 1x 1 1", number),
        ("normal 1% 1 1", number),
        ("normal 1 1 2147483648", number),
    ] {
        connection.send(&request(&[
            b"CONFIG",
            b"SET",
            NAME.as_bytes(),
            value.as_bytes(),
        ]));
        let error = format!(
            "-ERR CONFIG SET failed (possibly related to argument '{NAME}') - {reason}\r\n"
        );
        connection.expect_reply(error.as_bytes());
        expect_limit(&mut connection, START);
    }
}

#[test]
fn what_config_info_says() {
    let server = start_server();
    let connection = &mut server.connect("");
    let parts = [
        b"*1\r\n*6\r\n".to_vec(),
        array(&["name", NAME, "type", "special", "flags"]).split_off(4),
        array(&["multi-arg"]),
    ];
    run(connection, &format!("CONFIG INFO {NAME}"), &parts.concat());
}

#[test]
fn limits_as_arguments_of_the_server() {
    let option = format!("--{NAME}");
    let server = start_server_with(
        &[
            &option,
            "normal",
            "1",
            "1",
            "1",
            &option,
            "pubsub",
            "2mb",
            "2",
            "2",
            &option,
            "replica 3gb 0 0",
        ],
        &[],
    );
    expect_limit(
        &mut server.connect(""),
        "normal 1 1 1 slave 3221225472 0 0 pubsub 2097152 2 2",
    );
}

#[test]
fn limits_in_a_file_that_is_written_again() {
    let port = free_port().unwrap();
    let path: PathBuf = std::env::temp_dir().join(format!("hotkeep-output-limit-{port}"));
    let text = format!("{NAME} normal 1mb 2 3\n# more\n{NAME} pubsub 3gb 2kb 1\n");
    fs::write(&path, text).unwrap();
    let file = path.to_str().unwrap();
    let shown = "normal 1048576 2 3 slave 2097152 1000 7 pubsub 3221225472 2048 1";
    let server = start_server_with(&[file], &[]);
    let connection = &mut server.connect("");
    if is_valkey(connection) {
        set_limit(connection, "normal 1mb 2 3");
    }
    set_limit(connection, "replica 2mb 1000 7");
    expect_limit(connection, shown);
    run(connection, "CONFIG REWRITE", OK);
    let text = fs::read_to_string(&path).unwrap();
    let mut lines: Vec<_> = text.lines().filter(|line| line.starts_with(NAME)).collect();
    lines.sort();
    let wanted = ["normal 1mb 2 3", "pubsub 3gb 2kb 1", "replica 2mb 1000 7"];
    assert_eq!(lines, wanted.map(|limit| format!("{NAME} {limit}")));
    assert!(text.contains("# more\n"));
    let second = start_server_with(&[file], &[]);
    let connection = &mut second.connect("");
    if is_valkey(connection) {
        set_limit(connection, "normal 1mb 2 3");
    }
    expect_limit(connection, shown);
    fs::remove_file(&path).unwrap();
}

#[test]
fn a_reply_over_the_hard_limit() {
    let (server, mut asker) = start_with_limit("normal 1mb 0 0 pubsub 0 0 0");
    fill_list(&mut asker);
    let client = &mut server.connect("client: ");
    client.send(&request(&[b"LRANGE", b"list", b"0", b"-1"]));
    assert!(expect_end(client) < MANY * MESSAGE);
    wait_for_count(&mut asker, 1);
    run(&mut asker, "CONFIG RESETSTAT", OK);
    assert_eq!(count_closed(&mut asker), 0);
    let client = &mut server.connect("client: ");
    client.send(&request(&[b"LRANGE", b"list", b"0", b"99"]));
    client.receive_exactly(PART * MESSAGE);
    assert_eq!(count_closed(&mut asker), 0);
}

#[test]
fn a_reply_over_the_soft_limit() {
    let (server, mut asker) = start_with_limit("normal 0 1mb 2 pubsub 0 0 0");
    fill_list(&mut asker);
    let client = &mut server.connect("client: ");
    let start = Instant::now();
    client.send(&request(&[b"LRANGE", b"list", b"0", b"-1"]));
    wait_for_count(&mut asker, 1);
    assert!(start.elapsed() > SHORT);
    assert!(expect_end(client) < MANY * MESSAGE);
}

#[test]
fn a_subscriber_over_the_hard_limit() {
    let (server, mut asker) = start_with_limit("normal 0 0 0 pubsub 1mb 0 0");
    let client = &mut subscribe(&server);
    let one = request(&[b"PUBLISH", b"one", &[b'x'; MESSAGE]]);
    asker.send(&one.repeat(MANY));
    asker.receive_exactly(MANY * b":1\r\n".len());
    wait_for_count(&mut asker, 1);
    assert!(expect_end(client) < MANY * MESSAGE);
    publish_to_nobody(&mut asker);
    assert_eq!(count_closed(&mut asker), 1);
}

fn publish_to_nobody(connection: &mut Connection) {
    run(connection, "PUBLISH one x", b":0\r\n");
}

#[test]
fn a_subscriber_over_the_soft_limit() {
    let (server, mut asker) = start_with_limit("normal 0 0 0 pubsub 0 1mb 2");
    let client = &mut subscribe(&server);
    let start = Instant::now();
    publish(&mut asker, MANY);
    wait_for_count(&mut asker, 1);
    assert!(start.elapsed() > SHORT);
    assert!(expect_end(client) < MANY * MESSAGE);
}

#[test]
fn a_subscriber_that_catches_up_stays() {
    let (server, mut asker) = start_with_limit("normal 0 0 0 pubsub 0 1mb 2");
    let client = &mut subscribe(&server);
    client.read_ahead();
    let length = request(&[b"message", b"one", &[b'x'; MESSAGE]]).len();
    for _ in 0..3 {
        publish(&mut asker, MANY);
        client.receive_exactly_within(MANY * length, LIMIT);
        sleep(Duration::from_secs(1));
    }
    assert_eq!(count_closed(&mut asker), 0);
}

#[test]
fn a_lower_limit_counts_for_what_waits() {
    let (server, mut asker) = start_with_limit("normal 0 0 0 pubsub 0 0 0");
    let client = &mut subscribe(&server);
    publish(&mut asker, MANY);
    sleep(Duration::from_millis(300));
    assert_eq!(count_closed(&mut asker), 0);
    set_limit(&mut asker, "pubsub 1mb 0 0");
    wait_for_count(&mut asker, 1);
    assert!(expect_end(client) < MANY * MESSAGE);
}

#[test]
fn a_monitor_is_a_normal_client() {
    let (server, mut asker) = start_with_limit("normal 1mb 0 0 pubsub 0 0 0");
    let client = &mut server.connect("monitor: ");
    run(client, "MONITOR", OK);
    let one = request(&[b"ECHO", &[b'x'; MESSAGE]]);
    for _ in 0..MANY / PART {
        asker.send(&one.repeat(PART));
        asker.receive_exactly(PART * (MESSAGE + b"$5000\r\n\r\n".len()));
    }
    wait_for_count(&mut asker, 1);
    assert!(expect_end(client) < MANY * MESSAGE);
}

fn set_many(connection: &mut Connection) {
    let one = request(&[b"SET", b"key", &[b'x'; MESSAGE]]);
    for _ in 0..MANY / PART {
        connection.send(&one.repeat(PART));
        connection.expect_reply(&OK.repeat(PART));
    }
}

fn follow(server: &OwnServer) -> Connection {
    let mut client = server.connect("follower: ");
    client.send(&request(&[b"PSYNC", b"?", b"-1"]));
    client.receive_exactly(b"+FULLRESYNC".len());
    wait_for_replica(&mut server.connect("asker: "));
    client
}

fn wait_for_replica(asker: &mut Connection) {
    let deadline = Instant::now() + LIMIT;
    while !show(asker, "replication").contains("state=online") {
        assert!(Instant::now() < deadline, "no replica");
        sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_follower_over_a_limit() {
    for limit in ["replica 1mb 0 0", "replica 0 1mb 1"] {
        let (server, mut asker) = start_with_limit(limit);
        run(&mut asker, "CONFIG SET repl-backlog-size 1mb", OK);
        let client = &mut follow(&server);
        set_many(&mut asker);
        wait_for_count(&mut asker, 1);
        assert!(expect_end(client) < MANY * MESSAGE);
    }
}

#[test]
fn a_replica_over_a_limit() {
    for limit in ["replica 1mb 0 0", "replica 0 1mb 1"] {
        let (server, mut asker) = start_with_limit(limit);
        run(&mut asker, "CONFIG SET repl-backlog-size 1mb", OK);
        let replica = start_server();
        let port = server.port();
        let other = &mut replica.connect("replica: ");
        run(other, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
        wait_for_replica(&mut asker);
        replica.pause();
        set_many(&mut asker);
        wait_for_count(&mut asker, 1);
        replica.go_on();
        wait_for_replica(&mut asker);
    }
}
