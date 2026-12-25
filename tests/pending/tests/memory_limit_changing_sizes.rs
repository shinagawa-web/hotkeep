use support::{limit_memory, on_connection, set_many_within};

const LIMIT: usize = 20 * 1024 * 1024;
const BOUND: usize = 5 * LIMIT;
const SIZES: [usize; 4] = [100, 1000, 10_000, 200_000];

#[test]
fn from_small_to_large_values() {
    limit_memory("20mb");
    on_connection(|connection| {
        for size in SIZES {
            let keys = LIMIT * 3 / 2 / (size + 100);
            set_many_within(BOUND, connection, &format!("size-{size}"), 0..keys, size);
        }
    });
}
