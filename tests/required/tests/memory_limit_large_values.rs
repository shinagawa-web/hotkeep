use support::{count_present, limit_memory, on_connection, set_many_within};

const LIMIT: usize = 20 * 1024 * 1024;
const BOUND: usize = LIMIT * 5 / 2;
const SIZE: usize = 100_000;
const KEYS: usize = 6 * LIMIT / SIZE;

#[test]
fn values_of_100_kb() {
    limit_memory("20mb");
    on_connection(|connection| {
        set_many_within(BOUND, connection, "key", 0..KEYS, SIZE);
        let present = count_present(connection, "key", 0..KEYS);
        println!("{present} of {KEYS} keys are left");
        assert!(
            present * SIZE > LIMIT / 3,
            "only {present} values of {SIZE} bytes are left"
        );
    });
}
