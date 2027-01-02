use std::time::{Duration, Instant};
use support::{OK, array, run, set_many, start_server_with};

const NAME: &str = "key-load-delay";
const KEYS: usize = 100;
const LONG: Duration = Duration::from_millis(500);
const DEBUG: [&str; 2] = ["--enable-debug-command", "yes"];

#[test]
fn shown_only_by_its_whole_name() {
    let server = start_server_with(&[], &[]);
    let mut connection = server.connect("");
    let shown = array(&[NAME, "0"]);
    run(&mut connection, "CONFIG GET key-load-delay", &shown);
    run(&mut connection, "CONFIG GET KEY-LOAD-DELAY", &shown);
    for pattern in ["key-load*", "key-load-delay*", "key-load-dela?"] {
        for command in ["GET", "INFO"] {
            let line = format!("CONFIG {command} {pattern}");
            run(&mut connection, &line, b"*0\r\n");
        }
    }
    let both = "CONFIG GET key-load-delay key-load*";
    run(&mut connection, both, &shown);
    run(
        &mut connection,
        "CONFIG INFO key-load-delay",
        b"*1\r\n*8\r\n$4\r\nname\r\n$14\r\nkey-load-delay\r\n$4\r\ntype\r\n$7\r\nnumeric\r\n\
          $5\r\nflags\r\n*1\r\n$6\r\nhidden\r\n$5\r\nrange\r\n\
          *2\r\n$11\r\n-2147483648\r\n$10\r\n2147483647\r\n",
    );
}

#[test]
fn a_load_waits_at_each_key() {
    let server = start_server_with(&DEBUG, &[]);
    let mut connection = server.connect("");
    set_many(&mut connection, "key", 0..KEYS, 10);
    let mut reload = |delay: &str| {
        run(&mut connection, &format!("CONFIG SET {NAME} {delay}"), OK);
        let shown = array(&[NAME, delay]);
        run(&mut connection, &format!("CONFIG GET {NAME}"), &shown);
        let start = Instant::now();
        run(&mut connection, "DEBUG RELOAD", OK);
        let time = start.elapsed();
        run(&mut connection, "DBSIZE", b":100\r\n");
        time
    };
    for (delay, is_long) in [("5000", true), ("0", false), ("-1000", false)] {
        let time = reload(delay);
        assert_eq!(time >= LONG, is_long, "{time:?} with a delay of {delay}");
    }
}

#[test]
fn wrong_values_are_refused() {
    let server = start_server_with(&[], &[]);
    let mut connection = server.connect("");
    for (value, reason) in [
        (
            "2147483648",
            "argument must be between -2147483648 and 2147483647 inclusive",
        ),
        ("1ms", "argument couldn't be parsed into an integer"),
    ] {
        let start = "-ERR CONFIG SET failed (possibly related to argument";
        let error = format!("{start} '{NAME}') - {reason}\r\n");
        let line = format!("CONFIG SET {NAME} {value}");
        run(&mut connection, &line, error.as_bytes());
    }
}
