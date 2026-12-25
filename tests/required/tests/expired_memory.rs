use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, bulk, get, on_connection, request, server_memory};

const KEYS: usize = 50_000;
const VALUE: &[u8] = &[b'x'; 1000];
const WRITTEN: usize = KEYS * VALUE.len();
const TOGETHER: usize = 100;
const WAIT: Duration = Duration::from_millis(1500);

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
        write(connection, "expiring", &[b"PX", b"300"]);
        sleep(WAIT);
        write(connection, "lasting", &[]);
        get(connection, b"lasting-0", &bulk(VALUE));
        let growth = server_memory().saturating_sub(before);
        assert!(
            (WRITTEN..WRITTEN * 7 / 4).contains(&growth),
            "the memory grew by {growth} bytes for {WRITTEN} bytes kept and {WRITTEN} expired"
        );
    });
}
