use support::{count_present, on_connection, set_many};

const SMALL: usize = 50_000;
const LARGE: usize = 1000;

#[test]
fn nothing_is_removed() {
    on_connection(|connection| {
        set_many(connection, "small", 0..SMALL, 100);
        set_many(connection, "large", 0..LARGE, 100_000);
        assert_eq!(count_present(connection, "small", 0..SMALL), SMALL);
        assert_eq!(count_present(connection, "large", 0..LARGE), LARGE);
    });
}
