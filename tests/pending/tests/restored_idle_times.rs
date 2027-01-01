use std::{thread, time::Duration};

use support::{Connection, OK, on_connection, request, run, start_server};

const END: u64 = 1 << 24;
const MOST_LATE: u64 = 20;
const TIMES: [(u64, u64); 9] = [
    (END, 0),
    (END + 1000, 1000),
    (2 * END - 1, END - 1),
    (1 << 31, 0),
    ((1 << 32) - 1, END - 1),
    ((1 << 32) + 1000, 1000),
    (9_000_000_000, 7_412_224),
    (1 << 53, 0),
    (i64::MAX as u64, END - 1),
];

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn restore(connection: &mut Connection, key: &str, idle: u64) {
    run(connection, &format!("SET {key} value"), OK);
    connection.send(&request(&[b"DUMP", key.as_bytes()]));
    let length = receive_line(connection)[1..].parse::<usize>().unwrap();
    let mut dumped = connection.receive_exactly(length + 2);
    dumped.truncate(length);
    let idle = idle.to_string();
    let options: [&[u8]; 3] = [b"REPLACE", b"IDLETIME", idle.as_bytes()];
    let words = [&[b"RESTORE", key.as_bytes(), b"0", &dumped], &options[..]].concat();
    connection.send(&request(&words));
    connection.expect_reply(OK);
}

fn check_idle(connection: &mut Connection, key: &str, least: u64) {
    connection.send(&request(&[b"OBJECT", b"IDLETIME", key.as_bytes()]));
    let reply = receive_line(connection);
    let seconds = reply.trim_start_matches(':').parse::<u64>();
    assert!(
        seconds.is_ok_and(|seconds| seconds < END && (seconds + END - least) % END < MOST_LATE),
        "the idle time of {key} is {reply:?} and not {least}"
    );
}

fn check_times(connection: &mut Connection) {
    for (given, idle) in TIMES {
        let key = format!("idle:{given}");
        restore(connection, &key, given);
        check_idle(connection, &key, idle);
    }
}

#[test]
fn long_idle_times_start_again_at_zero() {
    on_connection(check_times);
}

#[test]
fn long_idle_times_with_each_policy() {
    let server = start_server();
    let mut connection = server.connect("policies");
    for policy in ["allkeys-lru", "volatile-lru", "noeviction"] {
        let line = format!("CONFIG SET maxmemory-policy {policy}");
        run(&mut connection, &line, OK);
        check_times(&mut connection);
    }
}

#[test]
fn an_idle_time_passes_the_end() {
    on_connection(|connection| {
        restore(connection, "idle:end", END - 2);
        thread::sleep(Duration::from_secs(3));
        check_idle(connection, "idle:end", 0);
    });
}
