use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, on_connection, request, run};

const NAMES: [&str; 8] = [
    "ttl",
    "pttl",
    "expiretime",
    "pexpiretime",
    "type",
    "exists",
    "watch",
    "no-touch",
];

static UNUSED_KEYS: LazyLock<()> = LazyLock::new(|| {
    on_connection(|connection| {
        for name in NAMES {
            run(connection, &format!("SET {name} v"), OK);
        }
    });
    sleep(Duration::from_millis(1500));
});

fn check_unused(connection: &mut Connection, key: &str) {
    connection.send(&request(&[b"OBJECT", b"IDLETIME", key.as_bytes()]));
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let reply = String::from_utf8(reply).unwrap();
    let seconds = reply.trim_start_matches(':').trim_end().parse();
    assert!(
        matches!(seconds, Ok(1..60)),
        "the idle time of {key} is {reply:?}"
    );
}

fn check_command(command: &str, key: &str, reply: &[u8]) {
    LazyLock::force(&UNUSED_KEYS);
    on_connection(|connection| {
        run(connection, &format!("{command} {key}"), reply);
        check_unused(connection, key);
    });
}

#[test]
fn ttl() {
    check_command("TTL", "ttl", b":-1\r\n");
}

#[test]
fn pttl() {
    check_command("PTTL", "pttl", b":-1\r\n");
}

#[test]
fn expiretime() {
    check_command("EXPIRETIME", "expiretime", b":-1\r\n");
}

#[test]
fn pexpiretime() {
    check_command("PEXPIRETIME", "pexpiretime", b":-1\r\n");
}

#[test]
fn type_of_a_key() {
    check_command("TYPE", "type", b"+string\r\n");
}

#[test]
fn exists() {
    check_command("EXISTS", "exists", b":1\r\n");
}

#[test]
fn watch() {
    check_command("WATCH", "watch", OK);
}

#[test]
fn get_after_no_touch() {
    LazyLock::force(&UNUSED_KEYS);
    on_connection(|connection| {
        run(connection, "CLIENT NO-TOUCH ON", OK);
        run(connection, "GET no-touch", b"$1\r\nv\r\n");
        check_unused(connection, "no-touch");
    });
}
