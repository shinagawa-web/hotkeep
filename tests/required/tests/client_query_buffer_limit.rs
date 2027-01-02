use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, OwnServer, array, request, run, start_server, start_server_with,
};

const LIMIT: Duration = Duration::from_secs(20);
const NAME: &str = "client-query-buffer-limit";
const LEAST: usize = 1 << 20;
const PART: usize = LEAST / 10;
const QUEUED: &[u8] = b"+QUEUED\r\n";

fn expect_limit(connection: &mut Connection, limit: &str) {
    let reply = array(&[NAME, limit]);
    run(connection, &format!("CONFIG GET {NAME}"), &reply);
}

fn set_limit(connection: &mut Connection, limit: &str) {
    run(connection, &format!("CONFIG SET {NAME} {limit}"), OK);
}

fn start_with_limit(limit: &str) -> (OwnServer, Connection) {
    let server = start_server();
    let mut connection = server.connect("");
    set_limit(&mut connection, limit);
    (server, connection)
}

fn count_closed(connection: &mut Connection) -> u64 {
    connection.send(&request(&[b"INFO", b"stats"]));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    let text = String::from_utf8(text).unwrap();
    let mut lines = text.lines();
    let count =
        lines.find_map(|line| line.strip_prefix("client_query_buffer_limit_disconnections:"));
    count.expect(&text).parse().unwrap()
}

fn expect_closed(asker: &mut Connection, client: &mut Connection, count: u64) {
    let (received, closed) = client.receive_for(LIMIT);
    assert_eq!(received, b"", "a reply to a request that is too long");
    assert!(closed, "the connection is still open");
    let deadline = Instant::now() + LIMIT;
    while count_closed(asker) != count {
        assert!(Instant::now() < deadline, "not {count} closed clients");
        sleep(Duration::from_millis(10));
    }
}

fn start_of_set(length: usize) -> Vec<u8> {
    format!("*3\r\n$3\r\nSET\r\n$3\r\nkey\r\n${length}\r\n").into_bytes()
}

fn part_of_set(length: usize, sent: usize) -> Vec<u8> {
    [start_of_set(length), vec![b'x'; sent]].concat()
}

fn whole_set(length: usize) -> Vec<u8> {
    request(&[b"SET", b"key", &vec![b'x'; length]])
}

fn expect_length(connection: &mut Connection, length: usize) {
    run(
        connection,
        "STRLEN key",
        format!(":{length}\r\n").as_bytes(),
    );
}

fn check_errors(values: &[&str], reason: &str) {
    let (_server, connection) = &mut start_with_limit("3mb");
    for value in values {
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
        expect_limit(connection, "3145728");
    }
}

#[test]
fn the_limit_is_1gb_at_the_start() {
    let server = start_server();
    let connection = &mut server.connect("");
    expect_limit(connection, "1073741824");
    assert_eq!(count_closed(connection), 0);
}

#[test]
fn the_limit_as_an_argument_of_the_server() {
    let server = start_server_with(&["--client-query-buffer-limit", "2mb"], &[]);
    expect_limit(&mut server.connect(""), "2097152");
}

#[test]
fn a_new_limit_is_shown() {
    let server = start_server();
    let connection = &mut server.connect("");
    for (limit, shown) in [
        ("1mb", "1048576"),
        ("1048576", "1048576"),
        ("2MB", "2097152"),
        ("2m", "2000000"),
        ("2gb", "2147483648"),
        ("9223372036854775807", "9223372036854775807"),
    ] {
        set_limit(connection, limit);
        expect_limit(connection, shown);
    }
}

#[test]
fn limits_out_of_range() {
    check_errors(
        &[
            "",
            "0",
            "1b",
            "1kb",
            "1048575",
            "9223372036854775808",
            "18446744073709551615",
            "8589934592gb",
        ],
        "argument must be between 1048576 and 9223372036854775807 inclusive",
    );
}

#[test]
fn values_that_are_no_memory() {
    check_errors(
        &["-1", "abc", "1.5mb", "5%", " 5mb", "18446744073709551616"],
        "argument must be a memory value",
    );
}

#[test]
fn what_config_info_says() {
    let server = start_server();
    let connection = &mut server.connect("");
    let parts = [
        b"*1\r\n*8\r\n".to_vec(),
        array(&["name", NAME, "type", "numeric", "flags"]).split_off(4),
        array(&["debug"]),
        array(&["range"]).split_off(4),
        array(&["1048576", "9223372036854775807"]),
    ];
    run(connection, &format!("CONFIG INFO {NAME}"), &parts.concat());
}

#[test]
fn the_longest_value_that_fits() {
    let (server, asker) = &mut start_with_limit("1mb");
    let other = &mut server.connect("other: ");
    other.send(&whole_set(LEAST - 2));
    other.expect_reply(OK);
    expect_length(asker, LEAST - 2);
    other.send(&whole_set(LEAST - 1));
    expect_closed(asker, other, 1);
    expect_length(asker, LEAST - 2);
}

#[test]
fn a_part_of_a_value_that_is_too_long() {
    let (server, asker) = &mut start_with_limit("1mb");
    let other = &mut server.connect("other: ");
    other.send(&part_of_set(LEAST * 2, LEAST));
    other.expect_nothing_more();
    assert_eq!(count_closed(asker), 0);
    other.send(b"x");
    expect_closed(asker, other, 1);
    let next = &mut server.connect("next: ");
    next.send(&part_of_set(LEAST * 2, LEAST + 1));
    expect_closed(asker, next, 2);
    run(asker, "GET key", MISSING);
    run(asker, "CONFIG RESETSTAT", OK);
    assert_eq!(count_closed(asker), 0);
}

#[test]
fn many_values_that_each_fit() {
    let (server, asker) = &mut start_with_limit("1mb");
    let other = &mut server.connect("other: ");
    let value = vec![b'x'; PART * 7];
    other.send(&request(&[
        b"MSET", b"key", &value, b"b", &value, b"c", &value,
    ]));
    other.expect_reply(OK);
    other.send(&whole_set(1000).repeat(3000));
    other.expect_reply(&OK.repeat(3000));
    expect_length(asker, 1000);
    assert_eq!(count_closed(asker), 0);
}

#[test]
fn a_limit_that_changes_during_a_request() {
    let (server, asker) = &mut start_with_limit("1mb");
    let other = &mut server.connect("other: ");
    let whole = whole_set(LEAST * 2);
    let (first, last) = whole.split_at(LEAST / 2);
    other.send(first);
    other.expect_nothing_more();
    set_limit(asker, "4mb");
    other.send(last);
    other.expect_reply(OK);
    other.send(&part_of_set(LEAST * 3, LEAST * 2));
    other.expect_nothing_more();
    set_limit(asker, "1mb");
    other.send(&vec![b'x'; PART]);
    expect_closed(asker, other, 1);
    expect_length(asker, LEAST * 2);
}

#[test]
fn queued_requests_count() {
    let (server, asker) = &mut start_with_limit("1mb");
    let other = &mut server.connect("other: ");
    for end in ["EXEC", "DISCARD"] {
        run(other, "MULTI", OK);
        for length in [PART * 6, PART * 2] {
            other.send(&whole_set(length));
            other.expect_reply(QUEUED);
        }
        let reply: &[u8] = match end {
            "EXEC" => b"*2\r\n+OK\r\n+OK\r\n",
            _ => OK,
        };
        run(other, end, reply);
    }
    run(other, "MULTI", OK);
    other.send(&whole_set(PART * 6));
    other.expect_reply(QUEUED);
    other.send(&whole_set(PART * 6));
    expect_closed(asker, other, 1);
    expect_length(asker, PART * 2);
}

#[test]
fn short_queued_requests_count() {
    let (server, asker) = &mut start_with_limit("1mb");
    let other = &mut server.connect("other: ");
    run(other, "MULTI", OK);
    let one = whole_set(1000);
    other.send(&one.repeat(500));
    other.expect_reply(&QUEUED.repeat(500));
    for _ in 0..1000 {
        if !other.send_if_taken(&one) {
            break;
        }
    }
    let (_, closed) = other.receive_for(LIMIT);
    assert!(closed, "the connection is still open");
    run(asker, "GET key", MISSING);
    assert_eq!(count_closed(asker), 1);
}
