use std::thread::{scope, sleep};
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, array, request, run, start_server, start_server_with};

const NAME: &str = "timeout";
const LIMIT: Duration = Duration::from_secs(10);
const LONGER: Duration = Duration::from_secs(4);
const PONG: &[u8] = b"+PONG\r\n";
const LARGE: usize = 48 << 20;

fn set_timeout(connection: &mut Connection, seconds: &str) {
    run(connection, &format!("CONFIG SET {NAME} {seconds}"), OK);
}

fn expect_timeout(connection: &mut Connection, seconds: &str) {
    let reply = array(&[NAME, seconds]);
    run(connection, &format!("CONFIG GET {NAME}"), &reply);
}

fn start_with_timeout(seconds: &str) -> OwnServer {
    start_server_with(&["--timeout", seconds], &[])
}

fn expect_closed(client: &mut Connection) {
    let start = Instant::now();
    let (received, closed) = client.receive_for(LIMIT);
    assert_eq!(received, b"");
    assert!(closed, "the connection is still open");
    let spent = start.elapsed();
    assert!(spent > Duration::from_millis(500), "closed after {spent:?}");
}

fn expect_open(client: &mut Connection) {
    let (_, closed) = client.receive_for(LONGER);
    assert!(!closed, "the connection is closed");
}

#[test]
fn nobody_is_closed_at_the_start() {
    let server = start_server();
    let client = &mut server.connect("");
    expect_timeout(client, "0");
    expect_open(client);
    run(client, "PING", PONG);
}

#[test]
fn idle_clients_are_closed() {
    let server = start_with_timeout("1");
    let mut plain = server.connect("plain: ");
    let mut used = server.connect("used: ");
    run(&mut used, "PING", PONG);
    let mut open = server.connect("open: ");
    run(&mut open, "MULTI", OK);
    let mut watching = server.connect("watching: ");
    run(&mut watching, "WATCH key", OK);
    let mut exempt = server.connect("exempt: ");
    run(&mut exempt, "CLIENT NO-EVICT ON", OK);
    let mut half = server.connect("half: ");
    half.send(b"*2\r\n$3\r\nGET\r\n");
    scope(|scope| {
        for client in [
            &mut plain,
            &mut used,
            &mut open,
            &mut watching,
            &mut exempt,
            &mut half,
        ] {
            scope.spawn(move || expect_closed(client));
        }
    });
}

#[test]
fn a_client_that_goes_on_stays() {
    let server = start_with_timeout("2");
    let client = &mut server.connect("");
    for _ in 0..12 {
        run(client, "PING", PONG);
        sleep(Duration::from_millis(300));
    }
    expect_closed(client);
}

#[test]
fn clients_that_listen_or_wait_stay() {
    let server = start_with_timeout("1");
    let mut clients = Vec::new();
    for (line, length) in [
        ("SUBSCRIBE one", 26),
        ("PSUBSCRIBE one", 27),
        ("SSUBSCRIBE one", 27),
        ("MONITOR", 5),
        ("BLPOP missing 0", 0),
        ("XREAD BLOCK 0 STREAMS missing 0", 0),
    ] {
        let mut client = server.connect(line);
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        client.send(&request(&words));
        let _ = client.receive_exactly(length);
        clients.push(client);
    }
    scope(|scope| {
        for client in &mut clients {
            scope.spawn(move || expect_open(client));
        }
    });
}

#[test]
fn a_client_is_idle_from_the_end_of_its_wait() {
    let server = start_with_timeout("1");
    let client = &mut server.connect("");
    client.send(&request(&[b"BLPOP", b"missing", b"3"]));
    client.expect_reply(b"*-1\r\n");
    run(client, "PING", PONG);
    run(
        client,
        "SUBSCRIBE one",
        b"*3\r\n$9\r\nsubscribe\r\n$3\r\none\r\n:1\r\n",
    );
    expect_open(client);
    run(
        client,
        "UNSUBSCRIBE one",
        b"*3\r\n$11\r\nunsubscribe\r\n$3\r\none\r\n:0\r\n",
    );
    expect_closed(client);
}

#[test]
fn a_client_that_reads_slowly_stays() {
    let server = start_with_timeout("1");
    let client = &mut server.connect("");
    let asker = &mut server.connect("asker: ");
    asker.send(&request(&[b"SETRANGE", b"key", b"50331647", b"x"]));
    asker.expect_reply(b":50331648\r\n");
    client.send(&request(&[b"GET", b"key"]));
    client.expect_reply(b"$50331648\r\n");
    for _ in 0..16 {
        client.receive_exactly(LARGE / 16);
        sleep(Duration::from_millis(200));
    }
    client.expect_reply(b"\r\n");
}

#[test]
fn a_client_that_reads_nothing_is_closed() {
    let server = start_with_timeout("1");
    let client = &mut server.connect("");
    let asker = &mut server.connect("asker: ");
    asker.send(&request(&[b"SETRANGE", b"key", b"50331647", b"x"]));
    asker.expect_reply(b":50331648\r\n");
    client.send(&request(&[b"GET", b"key"]));
    sleep(Duration::from_secs(4));
    let (mut length, mut closed) = (0, false);
    while !closed && length < LARGE {
        let received;
        (received, closed) = client.receive_for(LIMIT);
        length += received.len();
    }
    assert!(closed, "the connection is still open");
}

#[test]
fn a_new_timeout_counts_for_open_clients() {
    let server = start_server();
    let other = &mut server.connect("other: ");
    let client = &mut server.connect("");
    run(other, "PING", PONG);
    set_timeout(client, "1");
    expect_closed(other);
    let client = &mut server.connect("");
    expect_timeout(client, "1");
    set_timeout(client, "0");
    expect_open(client);
    run(client, "PING", PONG);
}

#[test]
fn values_that_are_refused() {
    let server = start_server();
    let connection = &mut server.connect("");
    let range = "argument must be between 0 and 2147483647 inclusive";
    let number = "argument couldn't be parsed into an integer";
    for (value, reason) in [
        ("-1", range),
        ("2147483648", range),
        ("", number),
        ("abc", number),
        ("1.5", number),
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
        expect_timeout(connection, "0");
    }
    set_timeout(connection, "2147483647");
    expect_timeout(connection, "2147483647");
}

#[test]
fn what_config_info_says() {
    let server = start_server();
    let connection = &mut server.connect("");
    let parts = [
        b"*1\r\n*8\r\n".to_vec(),
        array(&["name", NAME, "type", "numeric", "flags"]).split_off(4),
        b"*0\r\n".to_vec(),
        array(&["range"]).split_off(4),
        array(&["0", "2147483647"]),
    ];
    run(connection, &format!("CONFIG INFO {NAME}"), &parts.concat());
}
