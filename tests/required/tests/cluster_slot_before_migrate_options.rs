use support::{Connection, run, start_cluster};

const SYNTAX_ERROR: &[u8] = b"-ERR syntax error\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const TWO_SLOTS: &[u8] = b"-CROSSSLOT Keys in request don't hash to the same slot\r\n";
const TWO_KEY_PLACES: &[u8] = b"-ERR When using MIGRATE KEYS option, \
    the key argument must be set to the empty string\r\n";

fn check(connection: &mut Connection, lines: &[&str], reply: &[u8]) {
    for words in lines {
        println!("{words}");
        run(connection, &format!("MIGRATE 127.0.0.1 1 {words}"), reply);
    }
}

#[test]
fn the_slots_are_checked_before_the_options() {
    let servers = start_cluster(2);
    let mut connection = servers[0].connect("keys: ");
    let moved = format!("-MOVED 12182 127.0.0.1:{}\r\n", servers[1].port());
    let lines = [
        "foo 0 5 COPY FOO",
        "foo x 5",
        "foo 0 5 AUTH KEYS bar",
        " 0 5 FOO KEYS foo {foo}2",
        " x 5 keys foo",
        " 0 5 AUTH KEYS FOO KEYS foo",
    ];
    check(&mut connection, &lines, moved.as_bytes());
    let lines = [" 0 5 FOO KEYS foo bar", " x 5 KEYS foo bar"];
    check(&mut connection, &lines, TWO_SLOTS);
    let lines = ["bar 0 5 FOO", " 0 5 FOO KEYS bar", " 0 5 AUTH KEYS foo"];
    check(&mut connection, &lines, SYNTAX_ERROR);
    check(&mut connection, &["bar x 5", " x 5 KEYS bar"], NOT_A_NUMBER);
    let lines = ["foo 0 5 KEYS", "foo 0 5 KEYS bar", "bar x 5 KEYS foo"];
    check(&mut connection, &lines, TWO_KEY_PLACES);
}
