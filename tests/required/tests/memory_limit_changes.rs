use std::time::{Duration, Instant};
use support::{Connection, OK, exchange, request, run, start_server};

const FULL: &[u8] = b"-OOM command not allowed when used memory > 'maxmemory'.\r\n";
const VALUES: usize = 20;
const LENGTH: usize = 1024 * 1024;

fn set_limit(connection: &mut Connection, limit: &str) {
    run(connection, &format!("CONFIG SET maxmemory {limit}"), OK);
}

fn write_large(connection: &mut Connection) {
    let value = vec![b'v'; LENGTH];
    for number in 0..VALUES {
        let key = format!("large-{number}");
        exchange(connection, &request(&[b"SET", key.as_bytes(), &value]), OK);
    }
}

fn write_and_count(connection: &mut Connection) -> usize {
    run(connection, "SET small value", OK);
    connection.send(&request(&[b"DBSIZE"]));
    let mut count = connection.receive_exactly(4);
    if !count.ends_with(b"\r\n") {
        count.extend(connection.receive_exactly(1));
    }
    let digits = str::from_utf8(&count[1..count.len() - 2]).unwrap();
    digits.parse().unwrap()
}

fn check_limits(connection: &mut Connection) {
    for (limit, reply) in [
        ("10mb", FULL),
        ("100mb", OK),
        ("11mb", FULL),
        ("0", OK),
        ("0", OK),
        ("10mb", FULL),
    ] {
        println!("limit {limit}");
        set_limit(connection, limit);
        run(connection, "SET small value", reply);
    }
}

#[test]
fn keys_written_without_a_limit_count_for_the_next_one() {
    let server = start_server();
    let mut connection = server.connect("");
    run(
        &mut connection,
        "CONFIG SET maxmemory-policy noeviction",
        OK,
    );
    write_large(&mut connection);
    check_limits(&mut connection);
    set_limit(&mut connection, "0");
    run(&mut connection, "FLUSHALL SYNC", OK);
    set_limit(&mut connection, "10mb");
    run(&mut connection, "SET small value", OK);
    set_limit(&mut connection, "0");
    write_large(&mut connection);
    check_limits(&mut connection);
}

#[test]
fn lower_limit_removes_keys() {
    let server = start_server();
    let mut connection = server.connect("");
    run(
        &mut connection,
        "CONFIG SET maxmemory-policy allkeys-lru",
        OK,
    );
    set_limit(&mut connection, "100mb");
    write_large(&mut connection);
    run(&mut connection, "DBSIZE", b":20\r\n");
    set_limit(&mut connection, "10mb");
    let start = Instant::now();
    while write_and_count(&mut connection) > 11 {
        assert!(start.elapsed() < Duration::from_secs(10), "too many keys");
    }
}
