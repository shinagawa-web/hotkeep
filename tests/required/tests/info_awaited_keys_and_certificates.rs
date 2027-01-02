use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server_with};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const PONG: &[u8] = b"+PONG\r\n";

fn information(connection: &mut Connection, section: &str) -> String {
    let info = request(&[b"INFO", section.as_bytes()]);
    connection.send(&[info, request(&[b"PING"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(PONG) {
        reply.extend(connection.receive_exactly(1));
    }
    String::from_utf8_lossy(&reply).into()
}

fn expect_line(connection: &mut Connection, section: &str, line: &str) {
    let text = information(connection, section);
    assert!(
        text.contains(&format!("\r\n{line}\r\n")),
        "no {line}: {text}"
    );
}

fn wait_for_keys(connection: &mut Connection, keys: u64, for_groups: u64) {
    let lines = [
        format!("\r\ntotal_blocking_keys:{keys}\r\n"),
        format!("\r\ntotal_blocking_keys_on_nokey:{for_groups}\r\n"),
    ];
    let start = Instant::now();
    loop {
        let text = information(connection, "clients");
        if lines.iter().all(|line| text.contains(line)) {
            return;
        }
        assert!(start.elapsed() < LIMIT, "not {lines:?}: {text}");
        sleep(PAUSE);
    }
}

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

#[test]
fn keys_that_clients_wait_for_are_counted_once() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("counts");
    wait_for_keys(connection, 0, 0);
    let first = &mut server.connect("first");
    send(first, "BLPOP a b a 0");
    wait_for_keys(connection, 2, 0);
    let second = &mut server.connect("second");
    send(second, "BLPOP a c 0");
    wait_for_keys(connection, 3, 0);
    let third = &mut server.connect("third");
    run(third, "SELECT 1", OK);
    send(third, "BLPOP a 0.3");
    wait_for_keys(connection, 4, 0);
    wait_for_keys(connection, 3, 0);
    run(connection, "RPUSH a 1", b":1\r\n");
    wait_for_keys(connection, 2, 0);
    run(connection, "RPUSH a 1", b":1\r\n");
    wait_for_keys(connection, 0, 0);
}

#[test]
fn keys_that_readers_of_groups_wait_for_are_also_counted_apart() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("counts");
    let list = &mut server.connect("list");
    send(list, "BLPOP s 0");
    wait_for_keys(connection, 1, 0);
    run(connection, "XADD s 1-1 a b", b"$3\r\n1-1\r\n");
    run(connection, "XGROUP CREATE s g $", OK);
    let reader = &mut server.connect("reader");
    send(reader, "XREADGROUP GROUP g c BLOCK 0 STREAMS s >");
    wait_for_keys(connection, 1, 1);
    let plain = &mut server.connect("plain");
    send(plain, "XREAD BLOCK 0 STREAMS other $");
    wait_for_keys(connection, 2, 1);
    run(connection, "DEL s", b":1\r\n");
    wait_for_keys(connection, 2, 0);
}

#[test]
fn fields_of_things_that_are_not_used() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("fields");
    expect_line(connection, "server", "redis_git_sha1:00000000");
    expect_line(connection, "stats", "migrate_cached_sockets:0");
    for name in ["server", "server_alt", "client", "ca"] {
        for section in ["tls", "all", "everything"] {
            expect_line(connection, section, &format!("tls_{name}_cert_serial:none"));
            let line = format!("tls_{name}_cert_expires_in_seconds:0");
            expect_line(connection, section, &line);
        }
    }
    let text = information(connection, "tls");
    assert!(text.contains("\r\n# TLS\r\n"), "{text}");
    let text = information(connection, "default");
    assert!(!text.contains("# TLS"), "{text}");
}
