use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, array, request, run, start_server, start_server_with};

const PATIENCE: Duration = Duration::from_secs(20);
const BEFORE_TEN_SECONDS: Duration = Duration::from_secs(8);
const PAUSE: Duration = Duration::from_millis(10);
const LARGE: usize = 1 << 20;
const WRITES: usize = 24;
const NO_NUMBER: &str = "argument couldn't be parsed into an integer";
const LIMITS: &str = "argument must be between 0 and 2147483647 inclusive";

fn wait_until(mut is_met: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !is_met() {
        assert!(Instant::now() < deadline, "it takes too long");
        sleep(PAUSE);
    }
}

fn expect_setting(connection: &mut Connection, value: &str) {
    let shown = array(&["shutdown-timeout", value]);
    run(connection, "CONFIG GET shutdown-timeout", &shown);
}

fn choose(connection: &mut Connection, value: &str) {
    run(
        connection,
        &format!("CONFIG SET shutdown-timeout {value}"),
        OK,
    );
}

/// The replica is stopped, and more is written than the connection to it can hold.
fn leave_behind(primary: &OwnServer) -> (OwnServer, Connection) {
    let replica = start_server();
    let mut reader = replica.connect("replica: ");
    let mut writer = primary.connect("writer: ");
    let line = format!("REPLICAOF 127.0.0.1 {}", primary.port());
    run(&mut reader, &line, OK);
    run(&mut writer, "SET last 0", OK);
    writer.send(&request(&[b"WAIT", b"1", b"0"]));
    writer.expect_reply_within(b":1\r\n", PATIENCE);
    replica.pause();
    let text = vec![b'x'; LARGE];
    for number in 0..WRITES {
        let key = format!("key:{number}");
        writer.send(&request(&[b"SET", key.as_bytes(), &text]));
        writer.expect_reply(OK);
    }
    (replica, writer)
}

fn time_to_end(server: &OwnServer, start: Instant) -> Duration {
    wait_until(|| server.ended().is_some());
    assert!(server.ended().unwrap().success());
    start.elapsed()
}

#[test]
fn read_and_changed() {
    let server = start_server();
    let mut connection = server.connect("");
    expect_setting(&mut connection, "10");
    for value in ["0", "3", "2147483647"] {
        choose(&mut connection, value);
        expect_setting(&mut connection, value);
    }
}

#[test]
fn wrong_values_are_refused() {
    let server = start_server();
    let mut connection = server.connect("");
    for (value, reason) in [
        ("-1", LIMITS),
        ("2147483648", LIMITS),
        ("long", NO_NUMBER),
        ("1kb", NO_NUMBER),
    ] {
        let error = format!(
            "-ERR CONFIG SET failed (possibly related to argument 'shutdown-timeout') - \
             {reason}\r\n"
        );
        let line = format!("CONFIG SET shutdown-timeout {value}");
        run(&mut connection, &line, error.as_bytes());
        expect_setting(&mut connection, "10");
    }
}

#[test]
fn described() {
    let server = start_server();
    let mut connection = server.connect("");
    run(
        &mut connection,
        "CONFIG INFO shutdown-timeout",
        b"*1\r\n*8\r\n$4\r\nname\r\n$16\r\nshutdown-timeout\r\n$4\r\ntype\r\n$7\r\nnumeric\r\n\
          $5\r\nflags\r\n*0\r\n$5\r\nrange\r\n*2\r\n$1\r\n0\r\n$10\r\n2147483647\r\n",
    );
}

#[test]
fn the_wait_is_as_long_as_given_at_the_start() {
    let primary = start_server_with(&["--shutdown-timeout", "2"], &[]);
    let (replica, mut writer) = leave_behind(&primary);
    expect_setting(&mut writer, "2");
    let start = Instant::now();
    writer.send(&request(&[b"SHUTDOWN"]));
    let time = time_to_end(&primary, start);
    assert!(time > Duration::from_millis(1500), "{time:?}");
    assert!(time < BEFORE_TEN_SECONDS, "{time:?}");
    replica.go_on();
}

#[test]
fn no_wait_when_the_time_is_0() {
    let primary = start_server();
    let (replica, mut writer) = leave_behind(&primary);
    choose(&mut writer, "0");
    let start = Instant::now();
    writer.send(&request(&[b"SHUTDOWN"]));
    let time = time_to_end(&primary, start);
    assert!(time < BEFORE_TEN_SECONDS, "{time:?}");
    replica.go_on();
}

#[test]
fn a_change_does_not_move_the_end_of_a_wait() {
    let primary = start_server();
    let (replica, mut writer) = leave_behind(&primary);
    choose(&mut writer, "3");
    let mut ending = primary.connect("ending: ");
    let start = Instant::now();
    ending.send(&request(&[b"SHUTDOWN"]));
    ending.expect_nothing_more();
    choose(&mut writer, "1000");
    let time = time_to_end(&primary, start);
    assert!(time > Duration::from_millis(2500), "{time:?}");
    replica.go_on();
}
