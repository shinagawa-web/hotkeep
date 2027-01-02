use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, array, bulk, free_port, launch_server, request, run, start_server,
    start_server_with,
};

const NAME: &str = "maxmemory-eviction-tenacity";

fn set(connection: &mut Connection, value: &str) {
    connection.send(&request(&[
        b"CONFIG",
        b"SET",
        NAME.as_bytes(),
        value.as_bytes(),
    ]));
}

fn expect(connection: &mut Connection, value: &str) {
    run(
        connection,
        &format!("CONFIG GET {NAME}"),
        &array(&[NAME, value]),
    );
}

fn refuse(connection: &mut Connection, value: &str, reason: &str) {
    set(connection, value);
    let start = "-ERR CONFIG SET failed (possibly related to argument";
    let error = format!("{start} '{NAME}') - {reason}\r\n");
    connection.expect_reply(error.as_bytes());
}

fn expect_description(connection: &mut Connection, kind: &str, flags: &[&str], range: &[&str]) {
    let count = 6 + range.len().min(2);
    let mut wanted = format!("*1\r\n*{count}\r\n").into_bytes();
    for text in ["name", NAME, "type", kind, "flags"] {
        wanted.extend(bulk(text.as_bytes()));
    }
    wanted.extend(array(flags));
    if !range.is_empty() {
        wanted.extend([bulk(b"range"), array(range)].concat());
    }
    run(connection, &format!("CONFIG INFO {NAME}"), &wanted);
}

fn ends_at_once(value: &str) {
    let server = launch_server(free_port().unwrap(), &[&format!("--{NAME}"), value], &[]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Some(status) = server.ended() {
            assert!(!status.success(), "{value}");
            return;
        }
        sleep(Duration::from_millis(5));
    }
    panic!("the server starts with {value:?}");
}

fn with_file(value: &str, steps: impl FnOnce(&mut Connection, &dyn Fn(&str))) {
    let name = format!("hotkeep-{NAME}-{}", free_port().unwrap());
    let folder = std::env::temp_dir().join(name);
    fs::create_dir(&folder).unwrap();
    let file = folder.join("main.conf");
    fs::write(&file, format!("{NAME} {value}\n")).unwrap();
    let server = start_server_with(&[file.to_str().unwrap()], &[]);
    let connection = &mut server.connect("");
    steps(connection, &|wanted| {
        run(&mut server.connect("writer: "), "CONFIG REWRITE", OK);
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.starts_with(&format!("{NAME} {wanted}\n")), "{text}");
    });
    fs::remove_dir_all(&folder).unwrap();
}

const KEYS: usize = 60_000;

fn read_number(connection: &mut Connection) -> usize {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let text = str::from_utf8(&line[1..line.len() - 2]).unwrap();
    text.parse().unwrap()
}

fn fill(connection: &mut Connection) {
    run(connection, "CONFIG SET maxmemory 0", OK);
    run(connection, "CONFIG SET maxmemory-policy allkeys-random", OK);
    run(connection, "FLUSHALL", OK);
    let value = [b'x'; 100];
    let keys: Vec<_> = (0..KEYS).map(|key| format!("key:{key}")).collect();
    for keys in keys.chunks(1000) {
        let pairs = keys.iter().flat_map(|key| [key.as_bytes(), &value]);
        let words: Vec<_> = [&b"MSET"[..]].into_iter().chain(pairs).collect();
        connection.send(&request(&words));
        connection.expect_reply(OK);
    }
}

/// The keys left right after a lower limit, and those left when no more are removed.
fn lower_the_limit(connection: &mut Connection) -> (usize, usize) {
    let lower = request(&[b"CONFIG", b"SET", b"maxmemory", b"5mb"]);
    connection.send(&[lower, request(&[b"DBSIZE"])].concat());
    connection.expect_reply(OK);
    let first = read_number(connection);
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut last = first;
    loop {
        sleep(Duration::from_millis(50));
        connection.send(&request(&[b"DBSIZE"]));
        let now = read_number(connection);
        if now == last && now < KEYS * 9 / 10 {
            return (first, now);
        }
        last = now;
        assert!(Instant::now() < deadline, "{first} and then {now}");
    }
}

#[test]
fn a_command_removes_for_a_time_by_the_setting() {
    let server = start_server();
    let connection = &mut server.connect("");
    for (value, is_short) in [("0", true), ("5", true), ("100", false)] {
        set(connection, value);
        connection.expect_reply(OK);
        fill(connection);
        let (first, last) = lower_the_limit(connection);
        assert!(last < KEYS * 9 / 10, "{value}: {last}");
        let slack = KEYS / 50;
        assert_eq!(first > last + slack, is_short, "{value}: {first} {last}");
    }
}

#[test]
fn the_time_grows_with_the_setting() {
    let server = start_server();
    let connection = &mut server.connect("");
    let mut removed = Vec::new();
    for value in ["0", "10", "25"] {
        let count = (0..3).map(|_| {
            set(connection, value);
            connection.expect_reply(OK);
            fill(connection);
            KEYS - lower_the_limit(connection).0
        });
        removed.push(count.max().unwrap());
    }
    assert!(removed[0] * 2 < removed[1], "{removed:?}");
    assert!(removed[1] * 2 < removed[2], "{removed:?}");
}

#[test]
fn keys_go_without_more_commands() {
    let server = start_server();
    let connection = &mut server.connect("");
    set(connection, "0");
    connection.expect_reply(OK);
    fill(connection);
    run(connection, "CONFIG SET maxmemory 5mb", OK);
    sleep(Duration::from_millis(1500));
    connection.send(&request(&[b"DBSIZE"]));
    let left = read_number(connection);
    assert!(left < KEYS * 9 / 10, "{left}");
}

#[test]
fn it_is_a_number_up_to_100() {
    let server = start_server();
    let connection = &mut server.connect("");
    expect(connection, "10");
    expect_description(connection, "numeric", &[], &["0", "100"]);
    for value in ["0", "55", "100"] {
        set(connection, value);
        connection.expect_reply(OK);
        expect(connection, value);
    }
    for value in ["-1", "101"] {
        let reason = "argument must be between 0 and 100 inclusive";
        refuse(connection, value, reason);
    }
    for value in ["", "x", "5k"] {
        let reason = "argument couldn't be parsed into an integer";
        refuse(connection, value, reason);
    }
    expect(connection, "100");
    with_file("7", |connection, expect_file| {
        expect(connection, "7");
        set(connection, "8");
        connection.expect_reply(OK);
        expect_file("8");
    });
    for value in ["-1", "101", "x"] {
        ends_at_once(value);
    }
}
