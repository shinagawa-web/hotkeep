use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, array, bulk, free_port, launch_server, request, run, start_server,
    start_server_with,
};

const NAME: &str = "lazyfree-lazy-user-flush";
const KEYS: usize = 300;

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

fn count_freed(connection: &mut Connection) -> usize {
    connection.send(b"INFO stats\r\nINFO memory\r\n");
    let mut all = String::new();
    for _ in 0..2 {
        let mut line = Vec::new();
        while !line.ends_with(b"\r\n") {
            line.extend(connection.receive_exactly(1));
        }
        let length: usize = str::from_utf8(&line[1..]).unwrap().trim().parse().unwrap();
        all += &String::from_utf8(connection.receive_exactly(length + 2)).unwrap();
    }
    let found = all
        .lines()
        .find_map(|line| line.strip_prefix("lazyfreed_objects:"));
    found.expect("no count").parse().unwrap()
}

fn flush(connection: &mut Connection, line: &str) -> usize {
    run(connection, "CONFIG RESETSTAT", OK);
    for number in 0..KEYS {
        run(connection, &format!("SET key:{number} text"), OK);
    }
    run(connection, line, OK);
    run(connection, "DBSIZE", b":0\r\n");
    sleep(Duration::from_millis(100));
    count_freed(connection)
}

#[test]
fn a_flush_without_a_word_follows_the_setting() {
    let server = start_server();
    let connection = &mut server.connect("");
    for (value, count) in [("yes", KEYS), ("no", 0), ("yes", KEYS)] {
        set(connection, value);
        connection.expect_reply(OK);
        for name in ["FLUSHALL", "FLUSHDB"] {
            assert_eq!(flush(connection, name), count, "{name} with {value}");
            assert_eq!(flush(connection, &format!("{name} SYNC")), 0);
            assert_eq!(flush(connection, &format!("{name} ASYNC")), KEYS);
        }
        let script = "EVAL return(redis.call('FLUSHALL')) 0";
        assert_eq!(flush(connection, script), count, "a script with {value}");
    }
}

#[test]
fn shown_written_and_described() {
    with_file("no", |connection, expect_file| {
        expect(connection, "no");
        assert_eq!(flush(connection, "FLUSHALL"), 0);
        expect_file("no");
        set(connection, "YES");
        connection.expect_reply(OK);
        expect(connection, "yes");
        expect_file("yes");
    });
    let server = start_server();
    let connection = &mut server.connect("");
    expect(connection, "yes");
    refuse(connection, "1", "argument must be 'yes' or 'no'");
    expect_description(connection, "bool", &["debug"], &[]);
    ends_at_once("x");
}
