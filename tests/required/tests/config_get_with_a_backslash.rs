use support::{check, on_connection, run};

const FOUND: &[u8] = b"*2\r\n$9\r\ndatabases\r\n$2\r\n16\r\n";
const NOTHING: &[u8] = b"*0\r\n";

#[test]
fn a_backslash_without_a_pattern() {
    check(&[
        ("CONFIG GET \\databases", NOTHING),
        ("CONFIG GET database\\s", NOTHING),
        ("CONFIG GET DATABASE\\S", NOTHING),
        ("CONFIG GET databases\\", NOTHING),
    ]);
}

#[test]
fn a_backslash_in_a_pattern() {
    check(&[
        ("CONFIG GET \\database[s]", FOUND),
        ("CONFIG GET d\\atabase?", FOUND),
        ("CONFIG GET D\\ATABASES*", FOUND),
        ("CONFIG GET databases\\*", NOTHING),
    ]);
}

#[test]
fn a_backslash_beside_another_name() {
    on_connection(|connection| {
        run(connection, "CONFIG GET \\databases nope*", NOTHING);
        run(connection, "CONFIG GET \\databases database?", FOUND);
        run(connection, "CONFIG GET \\databases databases", FOUND);
    });
}
