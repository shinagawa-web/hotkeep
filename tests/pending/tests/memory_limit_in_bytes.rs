use support::{count_present, limit_memory, on_connection, set_many_within};

const LIMIT: usize = 20_000_000;
const BOUND: usize = LIMIT * 5 / 2;
const SIZE: usize = 1000;
const KEYS: usize = 4 * LIMIT / SIZE;

#[test]
fn a_limit_in_bytes() {
    limit_memory("20000000");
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
