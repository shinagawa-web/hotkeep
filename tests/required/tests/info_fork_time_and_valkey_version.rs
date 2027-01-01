use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, request, run, set_many, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const KEYS: usize = 100_000;
const SIZE: usize = 100;
const STARTED: &[u8] = b"+Background saving started\r\n";

fn information(connection: &mut Connection, section: &str) -> String {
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

fn find<'a>(text: &'a str, name: &str) -> &'a str {
    let mut lines = text.lines().filter_map(|line| line.split_once(':'));
    let found = lines.find(|(field, _)| *field == name);
    let Some((_, value)) = found else {
        panic!("INFO has no {name}: {text:?}");
    };
    value
}

fn place(text: &str, name: &str) -> usize {
    let mut names = text.lines().filter_map(|line| line.split_once(':'));
    let place = names.position(|(field, _)| field == name);
    place.unwrap_or_else(|| panic!("INFO has no {name}: {text:?}"))
}

fn expect_order(text: &str, names: [&str; 3]) {
    let places = names.map(|name| place(text, name));
    assert!(places.is_sorted(), "{names:?} are at {places:?}");
}

fn fork_time(connection: &mut Connection) -> u64 {
    let text = information(connection, "stats");
    let value = find(&text, "latest_fork_usec");
    let time = value.parse();
    time.unwrap_or_else(|_| panic!("latest_fork_usec is {value:?}"))
}

fn is_saving(connection: &mut Connection) -> bool {
    let text = information(connection, "persistence");
    find(&text, "rdb_bgsave_in_progress") != "0"
}

fn save(connection: &mut Connection) {
    run(connection, "BGSAVE", STARTED);
    let deadline = Instant::now() + LIMIT;
    while is_saving(connection) {
        assert!(Instant::now() < deadline, "the save does not end");
        sleep(PAUSE);
    }
}

#[test]
fn the_version_of_valkey_is_after_the_one_of_redis() {
    let server = start_server();
    let connection = &mut server.connect("");
    let text = information(connection, "server");
    assert_eq!(find(&text, "valkey_version"), "9.2.2");
    expect_order(&text, ["redis_version", "valkey_version", "server_mode"]);
}

#[test]
fn the_fork_time_is_between_the_channels_and_the_errors() {
    let server = start_server();
    let connection = &mut server.connect("");
    let text = information(connection, "stats");
    let names = ["pubsub_patterns", "latest_fork_usec", "total_error_replies"];
    expect_order(&text, names);
}

#[test]
fn the_fork_time_is_a_whole_number_after_a_save_without_keys() {
    let server = start_server();
    let connection = &mut server.connect("");
    assert_eq!(fork_time(connection), 0);
    save(connection);
    fork_time(connection);
}

#[test]
fn the_fork_time_is_above_zero_after_a_save_of_many_keys() {
    let server = start_server();
    let connection = &mut server.connect("");
    set_many(connection, "key", 0..KEYS, SIZE);
    assert_eq!(fork_time(connection), 0);
    save(connection);
    assert_ne!(fork_time(connection), 0);
}
