use support::{count_present, limit_memory, on_connection, set_many};

const KEYS: usize = 60_000;
const SIZE: usize = 1000;

#[test]
fn a_limit_in_gb() {
    limit_memory("1GB");
    on_connection(|connection| {
        set_many(connection, "key", 0..KEYS, SIZE);
        assert_eq!(count_present(connection, "key", 0..KEYS), KEYS);
    });
}
