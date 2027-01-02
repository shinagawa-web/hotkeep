use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, array, request, run, start_server, start_server_with};

const NAME: &str = "tcp-keepalive";
const PONG: &[u8] = b"+PONG\r\n";
const OPEN: &str = "01";
const KEPT_ALIVE: &str = "02";
const NONE: &str = "00";
const LONGEST_WAIT: Duration = Duration::from_secs(5);

fn set_time(connection: &mut Connection, seconds: &str) {
    run(connection, &format!("CONFIG SET {NAME} {seconds}"), OK);
}

fn expect_time(connection: &mut Connection, seconds: &str) {
    let reply = array(&[NAME, seconds]);
    run(connection, &format!("CONFIG GET {NAME}"), &reply);
}

/// The seconds until each connection is asked if it is still there, the shortest first.
fn times(server: &OwnServer, count: usize) -> Vec<Option<u64>> {
    let deadline = Instant::now() + LONGEST_WAIT;
    loop {
        let times = quiet_times(server);
        if let Some(times) = times.filter(|times| times.len() == count) {
            return times;
        }
        assert!(Instant::now() < deadline, "not {count} connections");
        sleep(Duration::from_millis(10));
    }
}

/// Nothing while something sent is not yet confirmed.
fn quiet_times(server: &OwnServer) -> Option<Vec<Option<u64>>> {
    let own = format!(":{:04X}", server.port());
    let all = fs::read_to_string("/proc/net/tcp").unwrap();
    let lines = all
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>());
    let lines = lines.filter(|words| words[1].ends_with(&own) && words[3] == OPEN);
    let times = lines.map(|words| {
        let (kind, left) = words[5].split_once(':').unwrap();
        let left = u64::from_str_radix(left, 16).unwrap();
        let is_quiet = [KEPT_ALIVE, NONE].contains(&kind);
        is_quiet.then(|| (kind == KEPT_ALIVE).then_some(left.div_ceil(100)))
    });
    let mut times: Vec<_> = times.collect::<Option<_>>()?;
    times.sort();
    Some(times)
}

fn expect_about(time: Option<u64>, seconds: u64) {
    let time = time.expect("the connection is not kept alive");
    assert!((seconds - 10..=seconds + 1).contains(&time), "{time}");
}

#[test]
fn connections_are_kept_alive_from_the_start() {
    let server = start_server();
    let connection = &mut server.connect("");
    expect_time(connection, "300");
    let [time] = times(&server, 1)[..] else {
        panic!("not one connection");
    };
    expect_about(time, 300);
}

#[test]
fn a_new_time_counts_for_new_connections() {
    let server = start_server_with(&["--tcp-keepalive", "100"], &[]);
    let first = &mut server.connect("first: ");
    expect_time(first, "100");
    set_time(first, "40");
    expect_time(first, "40");
    let second = &mut server.connect("second: ");
    run(second, "PING", PONG);
    let [short, long] = times(&server, 2)[..] else {
        panic!("not two connections");
    };
    expect_about(short, 40);
    expect_about(long, 100);
}

#[test]
fn without_a_time_no_connection_is_kept_alive() {
    let server = start_server_with(&["--tcp-keepalive", "0"], &[]);
    let connection = &mut server.connect("");
    expect_time(connection, "0");
    assert_eq!(times(&server, 1), [None]);
}

#[test]
fn times_that_the_system_does_not_take() {
    let server = start_server();
    let first = &mut server.connect("first: ");
    for seconds in ["1", "2147483647"] {
        set_time(first, seconds);
        expect_time(first, seconds);
        run(&mut server.connect("other: "), "PING", PONG);
    }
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
        expect_time(connection, "300");
    }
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
