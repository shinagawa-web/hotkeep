use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, set, start_cluster, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const QUIET: Duration = Duration::from_millis(400);
const MEGABYTE: u64 = 1024 * 1024;
const ONE: &[u8] = b":1\r\n";

fn number(connection: &mut Connection, section: &[u8], name: &str) -> u64 {
    connection.send(&request(&[b"INFO", section]));
    let mut start = Vec::new();
    while !start.ends_with(b"\r\n") {
        start.extend(connection.receive_exactly(1));
    }
    let length = String::from_utf8_lossy(&start[1..]).trim_end().parse();
    let text = connection.receive_exactly(length.unwrap());
    connection.expect_reply(b"\r\n");
    let text = String::from_utf8(text).unwrap();
    let mut fields = text.lines().filter_map(|line| line.split_once(':'));
    let found = fields.find(|(field, _)| *field == name);
    found.unwrap().1.parse().unwrap()
}

fn wait_for_expired(connection: &mut Connection, expected: u64) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let expired = number(connection, b"stats", "expired_keys");
        if expired == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{expired} of {expected} keys are removed"
        );
        sleep(PAUSE);
    }
}

fn check_earlier_ends(server: &OwnServer) {
    let connection = &mut server.connect("");
    for number in 0..200 {
        run(connection, &format!("SET key-{number} v EX 1000"), OK);
    }
    sleep(QUIET);
    for number in 0..200 {
        run(connection, &format!("PEXPIRE key-{number} 50"), ONE);
        if number % 20 == 0 {
            sleep(PAUSE);
        }
    }
    wait_for_expired(connection, 200);
    for number in 0..200 {
        run(connection, &format!("SET key-{number} v PX 300"), OK);
    }
    wait_for_expired(connection, 400);
}

#[test]
fn keys_with_an_earlier_end_are_removed_without_a_read() {
    check_earlier_ends(&start_server());
}

#[test]
fn keys_of_a_cluster_with_an_earlier_end_are_removed_without_a_read() {
    check_earlier_ends(&start_cluster(1)[0]);
}

#[test]
fn the_peak_holds_memory_that_was_used_between_two_reads() {
    let server = start_server();
    let connection = &mut server.connect("");
    let value = vec![b'x'; 10 * MEGABYTE as usize];
    let first = number(connection, b"memory", "used_memory_peak");
    let deadline = Instant::now() + LIMIT;
    loop {
        sleep(QUIET);
        set(connection, b"key", &value);
        sleep(QUIET);
        run(connection, "DEL key", ONE);
        let peak = number(connection, b"memory", "used_memory_peak");
        if peak >= first + 9 * MEGABYTE {
            return;
        }
        assert!(Instant::now() < deadline, "the peak {peak} is too low");
    }
}
