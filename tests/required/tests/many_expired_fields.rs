use std::collections::BTreeSet;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, on_connection, request, run};

const LIMIT: Duration = Duration::from_secs(20);
const LARGE: usize = 20_000;
const SMALL: usize = 50;
const STAYING: usize = 100;

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().to_string()
}

fn read_text(connection: &mut Connection) -> String {
    let line = read_line(connection);
    let length: usize = line.strip_prefix('$').unwrap().parse().unwrap();
    let mut text = connection.receive_exactly(length + 2);
    text.truncate(length);
    String::from_utf8(text).unwrap()
}

fn read_list(connection: &mut Connection) -> Vec<String> {
    let line = read_line(connection);
    let length: usize = line.strip_prefix('*').unwrap().parse().unwrap();
    (0..length).map(|_| read_text(connection)).collect()
}

fn list(connection: &mut Connection, line: &str) -> Vec<String> {
    println!("{line}");
    send(connection, line);
    read_list(connection)
}

fn staying(start: &str) -> BTreeSet<String> {
    (0..STAYING).map(|n| format!("{start}{n}")).collect()
}

fn fill(connection: &mut Connection, key: &str, expiring: usize, milliseconds: usize) {
    let old: Vec<_> = (0..expiring).map(|n| format!("old{n}")).collect();
    let pairs: String = old.iter().map(|field| format!(" {field} gone")).collect();
    let stay: String = (0..STAYING).map(|n| format!(" stay{n} value{n}")).collect();
    let fields = format!("HSET {key}{pairs}{stay}");
    run(
        connection,
        &fields,
        format!(":{}\r\n", expiring + STAYING).as_bytes(),
    );
    send(
        connection,
        &format!(
            "HPEXPIRE {key} {milliseconds} FIELDS {expiring} {}",
            old.join(" ")
        ),
    );
    let reply = format!("*{expiring}\r\n{}", ":1\r\n".repeat(expiring));
    connection.expect_reply(reply.as_bytes());
}

fn wait_until_expired(connection: &mut Connection, key: &str) {
    let start = Instant::now();
    loop {
        send(connection, &format!("HEXISTS {key} old0"));
        if read_line(connection) == ":0" {
            return;
        }
        assert!(start.elapsed() < LIMIT, "the fields of {key} never expire");
    }
}

fn wait_for_length(connection: &mut Connection, key: &str, length: usize) {
    let start = Instant::now();
    loop {
        send(connection, &format!("HLEN {key}"));
        if read_line(connection) == format!(":{length}") {
            return;
        }
        assert!(start.elapsed() < LIMIT, "HLEN {key} never ends");
        sleep(Duration::from_millis(5));
    }
}

fn expired(connection: &mut Connection, key: &str, expiring: usize) {
    fill(connection, key, expiring, 50);
    wait_until_expired(connection, key);
}

fn walk(connection: &mut Connection, key: &str) -> Vec<String> {
    let mut cursor = "0".to_string();
    let mut found = Vec::new();
    loop {
        send(connection, &format!("HSCAN {key} {cursor} COUNT 100"));
        assert_eq!(read_line(connection), "*2");
        cursor = read_text(connection);
        found.extend(read_list(connection));
        if cursor == "0" {
            return found;
        }
    }
}

fn check_pairs(shown: &[String]) {
    for pair in shown.chunks(2) {
        assert_eq!(pair[0].replace("stay", "value"), pair[1]);
    }
}

fn on_both(name: &str, check: impl Fn(&mut Connection, &str)) {
    on_connection(|connection| {
        for expiring in [LARGE, SMALL] {
            let key = format!("{name}-{expiring}");
            expired(connection, &key, expiring);
            check(connection, &key);
        }
    });
}

#[test]
fn hgetall_shows_only_what_stays() {
    on_both("all", |connection, key| {
        let shown = list(connection, &format!("HGETALL {key}"));
        assert_eq!(shown.len(), 2 * STAYING);
        check_pairs(&shown);
        let names: BTreeSet<_> = shown.into_iter().step_by(2).collect();
        assert_eq!(names, staying("stay"));
    });
}

#[test]
fn hkeys_and_hvals_show_only_what_stays() {
    for (command, start) in [("HKEYS", "stay"), ("HVALS", "value")] {
        on_both(command, |connection, key| {
            let shown = list(connection, &format!("{command} {key}"));
            assert_eq!(shown.len(), STAYING);
            assert_eq!(BTreeSet::from_iter(shown), staying(start));
        });
    }
}

#[test]
fn hlen_after_the_expired_fields_are_gone() {
    on_both("length", |connection, key| {
        wait_for_length(connection, key, STAYING);
    });
}

#[test]
fn hrandfield_picks_only_what_stays() {
    on_both("random", |connection, key| {
        let names = staying("stay");
        send(connection, &format!("HRANDFIELD {key}"));
        assert!(names.contains(&read_text(connection)));
        for count in [-300, 10] {
            let shown = list(connection, &format!("HRANDFIELD {key} {count}"));
            assert!(shown.iter().all(|name| names.contains(name)));
        }
    });
}

#[test]
fn hrandfield_with_a_large_count_shows_all_that_stays() {
    on_both("random-all", |connection, key| {
        let shown = list(connection, &format!("HRANDFIELD {key} 100000 WITHVALUES"));
        assert_eq!(shown.len(), 2 * STAYING);
        check_pairs(&shown);
    });
}

#[test]
fn hscan_after_the_fields_have_expired() {
    on_both("scan", |connection, key| {
        let shown = walk(connection, key);
        check_pairs(&shown);
        let names: BTreeSet<_> = shown.into_iter().step_by(2).collect();
        assert_eq!(names, staying("stay"));
    });
}

#[test]
fn hscan_while_fields_expire_and_are_removed() {
    on_connection(|connection| {
        fill(connection, "walked", LARGE, 20);
        for _ in 0..5 {
            let shown = walk(connection, "walked");
            let names: BTreeSet<_> = shown.into_iter().step_by(2).collect();
            assert!(names.is_superset(&staying("stay")));
        }
    });
}

#[test]
fn exec_does_not_run_when_a_field_expires_after_watch() {
    on_both("watch-later", |connection, key| {
        send(connection, &format!("HPEXPIRE {key} 500 FIELDS 1 stay0"));
        send(connection, &format!("WATCH {key}"));
        connection.expect_reply(b"*1\r\n:1\r\n");
        connection.expect_reply(OK);
        wait_for_length(connection, key, STAYING - 1);
        run(connection, "MULTI", OK);
        run(connection, "PING", b"+QUEUED\r\n");
        run(connection, "EXEC", b"*-1\r\n");
    });
}
