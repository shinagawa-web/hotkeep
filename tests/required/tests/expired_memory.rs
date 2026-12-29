use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, bulk, get, on_connection, request, server_memory};

const KEYS: usize = 50_000;
const VALUE: &[u8] = &[b'x'; 1000];
const WRITTEN: usize = KEYS * VALUE.len();
const TOGETHER: usize = 100;
const WAIT: Duration = Duration::from_millis(1500);
const PAUSE: Duration = Duration::from_millis(20);

fn used_memory(connection: &mut Connection) -> usize {
    connection.send(&request(&[b"INFO", b"memory"]));
    let mut length = connection.receive_exactly(1);
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length: usize = String::from_utf8_lossy(&length[1..])
        .trim_end()
        .parse()
        .unwrap();
    let reply = connection.receive_exactly(length + 2);
    let text = String::from_utf8_lossy(&reply);
    let used = text
        .lines()
        .find_map(|line| line.strip_prefix("used_memory:"));
    used.unwrap().parse().unwrap()
}

fn write(connection: &mut Connection, name: &str, options: &[&[u8]]) {
    for start in (0..KEYS).step_by(TOGETHER) {
        let mut requests = Vec::new();
        for number in start..start + TOGETHER {
            let key = format!("{name}-{number}");
            let arguments = [&[b"SET", key.as_bytes(), VALUE], options].concat();
            requests.extend(request(&arguments));
        }
        connection.send(&requests);
        connection.expect_reply(&OK.repeat(TOGETHER));
    }
}

#[test]
fn expired_keys_free_their_memory() {
    on_connection(|connection| {
        let before = server_memory();
        let used_before = used_memory(connection);
        write(connection, "expiring", &[b"PX", b"300"]);
        let written = Instant::now();
        while used_memory(connection) > used_before + WRITTEN / 10 && written.elapsed() < WAIT {
            sleep(PAUSE);
        }
        write(connection, "lasting", &[]);
        get(connection, b"lasting-0", &bulk(VALUE));
        let growth = server_memory().saturating_sub(before);
        assert!(
            (WRITTEN..WRITTEN * 7 / 4).contains(&growth),
            "the memory grew by {growth} bytes for {WRITTEN} bytes kept and {WRITTEN} expired"
        );
    });
}
