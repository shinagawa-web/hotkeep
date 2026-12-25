use std::thread::sleep;
use std::time::Duration;
use support::{
    Connection, MISSING, bulk, count_present, key, limit_memory, on_connection, request, set_many,
};

const KEYS: usize = 500;
const SIZE: usize = 1000;
const ROUNDS: usize = 5;
const PER_ROUND: usize = 6_000;
const PAUSE: Duration = Duration::from_millis(350);

fn read(connection: &mut Connection, key: &[u8]) {
    connection.send(&request(&[b"GET", key]));
    let start = connection.receive_exactly(MISSING.len());
    if start != MISSING {
        let value = bulk(&[b'v'; SIZE]);
        assert_eq!(start, value[..MISSING.len()]);
        connection.expect_reply(&value[MISSING.len()..]);
    }
}

#[test]
fn keys_that_are_read_stay() {
    limit_memory("20mb");
    on_connection(|connection| {
        set_many(connection, "read", 0..KEYS, SIZE);
        set_many(connection, "unread", 0..KEYS, SIZE);
        for round in 0..ROUNDS {
            sleep(PAUSE);
            for number in 0..KEYS {
                read(connection, &key("read", number));
            }
            let start = round * PER_ROUND;
            set_many(connection, "other", start..start + PER_ROUND, SIZE);
        }
        let read = count_present(connection, "read", 0..KEYS);
        let unread = count_present(connection, "unread", 0..KEYS);
        println!("{read} read and {unread} other keys are left");
        assert!(
            read > KEYS / 2 && unread < KEYS / 4,
            "of {KEYS} keys each, {read} that were read and {unread} others are left"
        );
    });
}
