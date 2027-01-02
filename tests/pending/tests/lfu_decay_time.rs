use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, array, request, run, start_server, start_server_with};

const TICK: Duration = Duration::from_millis(1200);
const NO_NUMBER: &str = "argument couldn't be parsed into an integer";
const LIMITS: &str = "argument must be between 0 and 2147483647 inclusive";

fn expect_setting(connection: &mut Connection, value: &str) {
    let shown = array(&["lfu-decay-time", value]);
    run(connection, "CONFIG GET lfu-decay-time", &shown);
}

fn choose(connection: &mut Connection, value: &str) {
    run(
        connection,
        &format!("CONFIG SET lfu-decay-time {value}"),
        OK,
    );
}

fn restore(connection: &mut Connection, count: &str) {
    run(connection, "SET dumped v", OK);
    connection.send(&request(&[b"DUMP", b"dumped"]));
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&line[1..]).unwrap().trim_end();
    let dumped = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    let text = &dumped[..dumped.len() - 2];
    let count = count.as_bytes();
    let words: [&[u8]; 7] = [b"RESTORE", b"key", b"0", text, b"REPLACE", b"FREQ", count];
    connection.send(&request(&words));
    connection.expect_reply(OK);
}

#[test]
fn read_and_changed() {
    let server = start_server();
    let mut connection = server.connect("");
    expect_setting(&mut connection, "1");
    for value in ["0", "7", "2147483647"] {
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
        ("often", NO_NUMBER),
        ("1kb", NO_NUMBER),
    ] {
        let error = format!(
            "-ERR CONFIG SET failed (possibly related to argument 'lfu-decay-time') - \
             {reason}\r\n"
        );
        let line = format!("CONFIG SET lfu-decay-time {value}");
        run(&mut connection, &line, error.as_bytes());
        expect_setting(&mut connection, "1");
    }
}

#[test]
fn described() {
    let server = start_server();
    let mut connection = server.connect("");
    run(
        &mut connection,
        "CONFIG INFO lfu-decay-time",
        b"*1\r\n*8\r\n$4\r\nname\r\n$14\r\nlfu-decay-time\r\n$4\r\ntype\r\n$7\r\nnumeric\r\n\
          $5\r\nflags\r\n*0\r\n$5\r\nrange\r\n*2\r\n$1\r\n0\r\n$10\r\n2147483647\r\n",
    );
}

/// With a minute for each step a count could go down here, with these times it never does.
#[test]
fn counts_stay_when_the_time_is_0_or_long() {
    let arguments = ["--maxmemory-policy", "allkeys-lfu", "--lfu-decay-time", "0"];
    let server = start_server_with(&arguments, &[]);
    let mut connection = server.connect("");
    expect_setting(&mut connection, "0");
    for value in ["0", "1000"] {
        choose(&mut connection, value);
        restore(&mut connection, "100");
        sleep(TICK);
        run(&mut connection, "OBJECT FREQ key", b":100\r\n");
    }
}
