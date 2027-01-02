use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, array, request, run, start_server, start_server_with};

const LIMIT: Duration = Duration::from_secs(20);
const SHORT: Duration = Duration::from_millis(500);
const NAME: &str = "maxmemory-clients";
const MB: usize = 1 << 20;
const QUEUED: &[u8] = b"+QUEUED\r\n";
const PONG: &[u8] = b"+PONG\r\n";

fn expect_limit(connection: &mut Connection, limit: &str) {
    let reply = array(&[NAME, limit]);
    run(connection, &format!("CONFIG GET {NAME}"), &reply);
}

fn set_limit(connection: &mut Connection, limit: &str) {
    run(connection, &format!("CONFIG SET {NAME} {limit}"), OK);
}

fn read_text(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn count_evicted(connection: &mut Connection) -> u64 {
    let text = read_text(connection, "INFO stats");
    let mut lines = text.lines();
    let count = lines.find_map(|line| line.strip_prefix("evicted_clients:"));
    count.expect(&text).parse().unwrap()
}

fn expect_evicted(asker: &mut Connection, count: u64) {
    let deadline = Instant::now() + LIMIT;
    while count_evicted(asker) != count {
        assert!(Instant::now() < deadline, "not {count} evicted clients");
        sleep(Duration::from_millis(10));
    }
}

fn expect_closed(client: &mut Connection) {
    let (received, closed) = client.receive_for(LIMIT);
    assert_eq!(received, b"");
    assert!(closed, "the connection is still open");
}

fn start() -> (OwnServer, Connection) {
    let server = start_server();
    let mut asker = server.connect("");
    run(&mut asker, "CLIENT NO-EVICT ON", OK);
    (server, asker)
}

fn queue(client: &mut Connection, size: usize) {
    client.send(&request(&[b"SET", b"key", &vec![b'x'; size]]));
    client.expect_reply(QUEUED);
}

fn connect_with(server: &OwnServer, size: usize) -> Connection {
    let mut client = server.connect("other: ");
    run(&mut client, "MULTI", OK);
    queue(&mut client, size);
    client
}

fn check_errors(values: &[&str], reason: &str) {
    let (_server, asker) = &mut start();
    set_limit(asker, "3mb");
    for value in values {
        let words = [b"CONFIG", &b"SET"[..], NAME.as_bytes(), value.as_bytes()];
        asker.send(&request(&words));
        let error = format!(
            "-ERR CONFIG SET failed (possibly related to argument '{NAME}') - {reason}\r\n"
        );
        asker.expect_reply(error.as_bytes());
        expect_limit(asker, "3145728");
    }
}

#[test]
fn there_is_no_limit_at_the_start() {
    let (server, asker) = &mut start();
    expect_limit(asker, "0");
    let other = &mut connect_with(server, MB * 20);
    sleep(SHORT);
    run(other, "EXEC", b"*1\r\n+OK\r\n");
    assert_eq!(count_evicted(asker), 0);
}

#[test]
fn the_limit_as_an_argument_of_the_server() {
    for (limit, shown) in [("2mb", "2097152"), ("7%", "7%")] {
        let server = start_server_with(&["--maxmemory-clients", limit], &[]);
        expect_limit(&mut server.connect(""), shown);
    }
}

#[test]
fn a_new_limit_is_shown() {
    let (_server, asker) = &mut start();
    for (limit, shown) in [
        ("1", "1"),
        ("1kb", "1024"),
        ("2MB", "2097152"),
        ("9223372036854775807", "9223372036854775807"),
        ("1%", "1%"),
        ("100%", "100%"),
        ("0%", "0"),
        ("5%", "5%"),
        ("0", "0"),
    ] {
        set_limit(asker, limit);
        expect_limit(asker, shown);
    }
    asker.send(&request(&[b"CONFIG", b"SET", NAME.as_bytes(), b""]));
    asker.expect_reply(OK);
    expect_limit(asker, "0");
}

#[test]
fn values_that_are_no_limit() {
    check_errors(
        &[
            "-1", "-5%", "%", "abc", "1.5mb", "1mb%", " 5%", "5 %", "05%",
        ],
        "argument must be a memory or percent value",
    );
}

#[test]
fn more_than_100_percent() {
    check_errors(
        &["101%", "150%", "9223372036854775808"],
        "percentage argument must be less or equal to 100",
    );
}

#[test]
fn what_config_info_says() {
    let (_server, asker) = &mut start();
    let parts = [
        b"*1\r\n*8\r\n".to_vec(),
        array(&["name", NAME, "type", "numeric", "flags"]).split_off(4),
        b"*0\r\n".to_vec(),
        array(&["range"]).split_off(4),
        array(&["-100", "9223372036854775807"]),
    ];
    run(asker, &format!("CONFIG INFO {NAME}"), &parts.concat());
}

#[test]
fn the_largest_clients_are_evicted() {
    let (server, asker) = &mut start();
    let mut clients = [1, 8, 1, 20].map(|size| connect_with(server, size * MB));
    set_limit(asker, "7mb");
    expect_evicted(asker, 2);
    let [first, second, third, fourth] = &mut clients;
    expect_closed(second);
    expect_closed(fourth);
    sleep(SHORT);
    for client in [first, third] {
        run(client, "EXEC", b"*1\r\n+OK\r\n");
    }
    assert_eq!(count_evicted(asker), 2);
    run(asker, "CONFIG RESETSTAT", OK);
    assert_eq!(count_evicted(asker), 0);
}

#[test]
fn a_client_that_grows_is_evicted() {
    let (server, asker) = &mut start();
    set_limit(asker, "12mb");
    let small = &mut connect_with(server, MB);
    let other = &mut connect_with(server, MB * 2);
    sleep(SHORT);
    assert_eq!(count_evicted(asker), 0);
    other.send_if_taken(&request(&[b"SET", b"key", &vec![b'x'; MB * 10]]));
    expect_evicted(asker, 1);
    let (_, closed) = other.receive_for(LIMIT);
    assert!(closed, "the connection is still open");
    run(small, "EXEC", b"*1\r\n+OK\r\n");
}

#[test]
fn clients_with_no_evict_count_but_stay() {
    let (server, asker) = &mut start();
    set_limit(asker, "4mb");
    let small = &mut connect_with(server, MB);
    let other = &mut server.connect("other: ");
    run(other, "CLIENT NO-EVICT ON", OK);
    run(other, "MULTI", OK);
    queue(other, MB * 8);
    expect_evicted(asker, 1);
    expect_closed(small);
    sleep(SHORT);
    run(other, "EXEC", b"*1\r\n+OK\r\n");
    assert_eq!(count_evicted(asker), 1);
    run(other, "CLIENT NO-EVICT OFF", OK);
    run(other, "MULTI", OK);
    other.send_if_taken(&request(&[b"SET", b"key", &vec![b'x'; MB * 8]]));
    expect_evicted(asker, 2);
}

#[test]
fn no_evict_is_shown_and_ends_with_reset() {
    let (_server, asker) = &mut start();
    assert!(read_text(asker, "CLIENT INFO").contains(" flags=e "));
    run(asker, "RESET", b"+RESET\r\n");
    assert!(read_text(asker, "CLIENT INFO").contains(" flags=N "));
}

#[test]
fn a_part_of_maxmemory() {
    let (server, asker) = &mut start();
    set_limit(asker, "5%");
    let other = &mut connect_with(server, MB * 8);
    sleep(SHORT);
    run(other, "PING", QUEUED);
    assert_eq!(count_evicted(asker), 0);
    run(asker, "CONFIG SET maxmemory 100mb", OK);
    expect_evicted(asker, 1);
    expect_closed(other);
    let small = &mut connect_with(server, MB * 2);
    sleep(SHORT);
    run(small, "PING", QUEUED);
}

#[test]
fn a_limit_below_128_kb_counts_as_128_kb() {
    let (server, asker) = &mut start();
    set_limit(asker, "1");
    let other = &mut connect_with(server, 20_000);
    sleep(SHORT);
    run(other, "DISCARD", OK);
    run(other, "PING", PONG);
    run(other, "MULTI", OK);
    other.send_if_taken(&request(&[b"SET", b"key", &vec![b'x'; 200_000]]));
    expect_evicted(asker, 1);
}
