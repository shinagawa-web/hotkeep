use support::{limit_memory, on_connection, set_many_within};

const BOUND: usize = 35 * 1024 * 1024;
const KEYS: usize = 400_000;

#[test]
fn many_small_keys() {
    limit_memory("10mb");
    on_connection(|connection| set_many_within(BOUND, connection, "key", 0..KEYS, 10));
}
