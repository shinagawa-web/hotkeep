use std::thread::sleep;
use std::time::Duration;
use support::{count_present, limit_memory, on_connection, set_many};

const KEYS: usize = 6_000;
const SIZE: usize = 1000;
const PAUSE: Duration = Duration::from_millis(1500);

#[test]
fn keys_not_used_for_long_go_first() {
    limit_memory("20mb");
    on_connection(|connection| {
        set_many(connection, "old", 0..KEYS, SIZE);
        sleep(PAUSE);
        set_many(connection, "newer", 0..KEYS, SIZE);
        set_many(connection, "newest", 0..KEYS * 2, SIZE);
        let old = count_present(connection, "old", 0..KEYS);
        let newer = count_present(connection, "newer", 0..KEYS);
        println!("{old} old and {newer} newer keys are left");
        assert!(
            newer > KEYS / 2 && old < newer * 3 / 4,
            "of {KEYS} keys each, {old} old and {newer} newer ones are left"
        );
    });
}
