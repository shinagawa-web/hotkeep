use support::{OK, count_present, limit_memory, on_connection, run, set_many};

const FORMS: [&str; 5] = [
    "FLUSHALL",
    "FLUSHDB",
    "FLUSHALL ASYNC",
    "FLUSHDB SYNC",
    "FLUSHDB ASYNC",
];
const KEYS: usize = 6000;
const SIZE: usize = 1000;

#[test]
fn removed_keys_make_room() {
    limit_memory("20mb");
    on_connection(|connection| {
        for (round, form) in FORMS.into_iter().enumerate() {
            let name = format!("round-{round}");
            set_many(connection, &name, 0..KEYS, SIZE);
            assert_eq!(count_present(connection, &name, 0..KEYS), KEYS, "{form}");
            run(connection, form, OK);
            assert_eq!(count_present(connection, &name, 0..KEYS), 0, "{form}");
        }
        set_many(connection, "last", 0..KEYS * 5, SIZE);
        assert!(count_present(connection, "last", 0..KEYS * 5) < KEYS * 4);
    });
}
