use std::collections::BTreeSet;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_server};

const PONG: &[u8] = b"+PONG\r\n";
const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const TIME_TO_FORGET: Duration = Duration::from_millis(500);
const MANY: usize = 1500;

fn text(value: &str) -> String {
    format!("${}\r\n{value}\r\n", value.len())
}

fn list(keys: &[&str]) -> String {
    let keys: String = keys.iter().map(|key| text(key)).collect();
    format!("*{}\r\n{keys}", keys.matches('$').count())
}

fn told(keys: &[&str]) -> Vec<u8> {
    format!(">2\r\n{}{}", text("invalidate"), list(keys)).into()
}

fn split(line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    request(&words)
}

/// The replies to the lines, whatever they are.
fn ask(connection: &mut Connection, lines: &[&str]) -> String {
    let requests = lines.iter().chain(&["PING"]).map(|line| split(line));
    connection.send(&requests.collect::<Vec<_>>().concat());
    let mut received = Vec::new();
    while !received.ends_with(PONG) {
        received.extend(connection.receive_exactly(1));
    }
    received.truncate(received.len() - PONG.len());
    String::from_utf8(received).unwrap()
}

fn expect_nothing(connection: &mut Connection) {
    run(connection, "PING", PONG);
}

fn id(connection: &mut Connection) -> String {
    ask(connection, &["CLIENT ID"])[1..].trim_end().into()
}

/// The second client keeps values.
fn start(options: &str) -> (OwnServer, Connection, Connection) {
    let server = start_server();
    let other = server.connect("other: ");
    let mut keeper = server.connect("keeper: ");
    ask(&mut keeper, &["HELLO 3"]);
    run(&mut keeper, &format!("CLIENT TRACKING ON{options}"), OK);
    (server, other, keeper)
}

fn information(connection: &mut Connection, field: &str) -> usize {
    let found = ask(connection, &["INFO"]);
    let mut fields = found.lines().filter_map(|line| line.split_once(':'));
    let found = fields.find(|(name, _)| *name == field);
    found.expect(field).1.parse().unwrap()
}

#[test]
fn other_readers_are_told_when_one_has_left() {
    let (server, mut other, mut keeper) = start("");
    let mut reader = server.connect("reader: ");
    let id = id(&mut reader);
    let keys: Vec<_> = (0..MANY).map(|number| format!("key{number}")).collect();
    let line = format!("MGET {}", keys.join(" "));
    ask(&mut reader, &["HELLO 3", "CLIENT TRACKING ON", &line]);
    ask(&mut keeper, &["MGET key1 key2"]);
    assert_eq!(information(&mut other, "tracking_total_keys"), MANY);
    drop(reader);
    let deadline = Instant::now() + LIMIT;
    while ask(&mut other, &["CLIENT LIST"]).contains(&format!("id={id} ")) {
        assert!(Instant::now() < deadline, "the client is still there");
        sleep(PAUSE);
    }
    sleep(TIME_TO_FORGET);
    ask(&mut other, &["SET key1 1", "SET key3 1"]);
    keeper.expect_reply(&told(&["key1"]));
    ask(&mut other, &["SET key2 1"]);
    keeper.expect_reply(&told(&["key2"]));
    expect_nothing(&mut keeper);
}

#[test]
fn a_prefix_stays_until_its_last_client_ends() {
    let (server, mut other, mut keeper) = start(" BCAST PREFIX a");
    let mut second = server.connect("second: ");
    let line = "CLIENT TRACKING ON BCAST PREFIX a PREFIX bcd";
    ask(&mut second, &["HELLO 3", line]);
    assert_eq!(information(&mut other, "tracking_total_prefixes"), 2);
    run(&mut keeper, "CLIENT TRACKING OFF", OK);
    assert_eq!(information(&mut other, "tracking_total_prefixes"), 2);
    ask(&mut other, &["SET a1 1"]);
    second.expect_reply(&told(&["a1"]));
    expect_nothing(&mut keeper);
    run(&mut second, "CLIENT TRACKING OFF", OK);
    assert_eq!(information(&mut other, "tracking_total_prefixes"), 0);
    ask(&mut other, &["SET a1 2", "SET bcd 1"]);
    expect_nothing(&mut second);
}

#[test]
fn the_choice_of_reads_cannot_be_switched() {
    let error = b"-ERR You can't switch OPTIN/OPTOUT mode before disabling tracking for this \
        client, and then re-enabling it with a different mode.\r\n";
    for [first, second] in [["OPTIN", "OPTOUT"], ["OPTOUT", "OPTIN"]] {
        let (_server, _, mut keeper) = start(&format!(" {first}"));
        let line = format!("CLIENT TRACKING ON {second}");
        run(&mut keeper, &line, error);
        run(&mut keeper, "CLIENT TRACKING OFF", OK);
        run(&mut keeper, &line, OK);
    }
}

#[test]
fn the_state_is_shown_with_the_second_protocol() {
    let (_server, mut other, _) = start("");
    for (line, flags, redirect, prefixes) in [
        ("CLIENT TRACKING OFF", &["off"][..], "-1", &[][..]),
        (
            "CLIENT TRACKING ON BCAST PREFIX a",
            &["on", "bcast"],
            "0",
            &["a"],
        ),
    ] {
        ask(&mut other, &[line]);
        let expected = format!(
            "*6\r\n{}{}{}:{redirect}\r\n{}{}",
            text("flags"),
            list(flags),
            text("redirect"),
            text("prefixes"),
            list(prefixes)
        );
        run(&mut other, "CLIENT TRACKINGINFO", expected.as_bytes());
    }
}

#[test]
fn each_key_over_the_limit_is_told() {
    let (_server, mut other, mut keeper) = start("");
    run(&mut other, "CONFIG SET tracking-table-max-keys 1", OK);
    let mut received = String::new();
    for key in ["e", "d", "c", "b", "a"] {
        received += &ask(&mut keeper, &[&format!("GET {key}")]);
    }
    let known = ["a", "b", "c", "d", "e"].map(|key| told(&[key]));
    let known: BTreeSet<_> = known.into_iter().collect();
    let length = told(&["a"]).len();
    let mut found = BTreeSet::new();
    let missing = "_\r\n".repeat(5).len();
    while received.len() < missing + 4 * length {
        received += str::from_utf8(&keeper.receive_exactly(1)).unwrap();
    }
    for message in received.replace("_\r\n", "").as_bytes().chunks(length) {
        assert!(known.contains(message), "{received}");
        assert!(found.insert(message.to_vec()), "{received}");
    }
    expect_nothing(&mut keeper);
    assert_eq!(information(&mut other, "tracking_total_keys"), 1);
}

#[test]
fn no_key_is_forgotten_without_a_limit() {
    let (_server, mut other, mut keeper) = start("");
    run(&mut other, "CONFIG SET tracking-table-max-keys 0", OK);
    ask(&mut keeper, &["MGET a b c"]);
    assert_eq!(information(&mut other, "tracking_total_keys"), 3);
    expect_nothing(&mut keeper);
}

#[test]
fn commands_that_fail_read_no_keys() {
    let (_server, mut other, mut keeper) = start("");
    let lines = ["GET", "MISSING key", "SINTERCARD a key", "ZUNION 5 key"];
    ask(&mut keeper, &lines);
    assert_eq!(information(&mut other, "tracking_total_keys"), 0);
    ask(&mut other, &["SET key 1"]);
    expect_nothing(&mut keeper);
}
