use support::{limit_memory, on_connection, set_many_within};

const LIMIT: usize = 20 * 1024 * 1024;
const BOUND: usize = 5 * LIMIT;
const KEYS: usize = 7000;
const SIZES: [usize; 4] = [1000, 4000, 10_000, 20_000];

#[test]
fn overwritten_with_larger_values() {
    limit_memory("20mb");
    on_connection(|connection| {
        for size in SIZES {
            set_many_within(BOUND, connection, "key", 0..KEYS, size);
        }
    });
}
