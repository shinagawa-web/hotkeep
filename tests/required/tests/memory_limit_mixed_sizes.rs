use support::{count_present, limit_memory, on_connection, set_many};

const SMALL: usize = 40_000;
const LARGE: usize = 6;

#[test]
fn a_few_large_values_leave_most_small_ones() {
    limit_memory("20mb");
    on_connection(|connection| {
        set_many(connection, "small", 0..SMALL, 500);
        let before = count_present(connection, "small", 0..SMALL);
        set_many(connection, "large", 0..LARGE, 1_000_000);
        let after = count_present(connection, "small", 0..SMALL);
        println!("{before} small keys before, {after} after");
        assert!(
            after > before / 3,
            "of {before} small keys, {LARGE} large ones left {after}"
        );
    });
}
