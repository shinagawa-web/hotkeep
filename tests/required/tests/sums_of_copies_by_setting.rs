use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, array, bulk, free_port, launch_server, request, run, start_server,
    start_server_with,
};

const NAME: &str = "rdbchecksum";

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

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim().into()
}

fn read_copy(connection: &mut Connection) -> Vec<u8> {
    connection.send(b"SYNC\r\n");
    let mut line = String::new();
    while line.is_empty() {
        line = read_line(connection);
    }
    connection.receive_exactly(line[1..].parse().unwrap())
}

fn read_marked_copy(connection: &mut Connection) -> Vec<u8> {
    run(connection, "REPLCONF capa eof", OK);
    connection.send(b"SYNC\r\n");
    let mut line = String::new();
    while line.is_empty() {
        line = read_line(connection);
    }
    let mark = line.strip_prefix("$EOF:").unwrap().as_bytes();
    let mut copy = Vec::new();
    while !copy.ends_with(mark) {
        copy.extend(connection.receive_exactly(1));
    }
    copy.truncate(copy.len() - mark.len());
    copy
}

fn has_sum(copy: &[u8]) -> bool {
    assert!(
        copy.starts_with(b"VALKEY") || copy.starts_with(b"REDIS"),
        "{}",
        copy.escape_ascii()
    );
    let (rest, sum) = copy.split_last_chunk::<8>().unwrap();
    assert_eq!(rest.last(), Some(&0xff));
    *sum != [0; 8]
}

fn expect_sums(arguments: &[&str], wanted: bool) {
    let server = start_server_with(arguments, &[]);
    let connection = &mut server.connect("");
    run(connection, "SET key value", OK);
    let copy = read_copy(&mut server.connect("plain: "));
    assert_eq!(has_sum(&copy), wanted, "{arguments:?}");
    let copy = read_marked_copy(&mut server.connect("marked: "));
    assert_eq!(has_sum(&copy), wanted, "{arguments:?}");
    connection.send(b"DUMP key\r\n");
    let length = read_line(connection)[1..].parse::<usize>().unwrap();
    let value = connection.receive_exactly(length + 2);
    assert_ne!(value[length - 8..length], [0; 8], "{arguments:?}");
}

#[test]
fn copies_carry_a_sum_unless_it_is_off() {
    expect_sums(&[], true);
    expect_sums(&["--rdbchecksum", "YES"], true);
    expect_sums(&["--rdbchecksum", "no"], false);
}

#[test]
fn shown_written_and_described() {
    with_file("no", |connection, expect_file| {
        expect(connection, "no");
        for value in ["yes", "no", "x"] {
            refuse(connection, value, "can't set immutable config");
        }
        expect(connection, "no");
        expect_file("no");
    });
    let server = start_server();
    let connection = &mut server.connect("");
    expect(connection, "yes");
    expect_description(connection, "bool", &["immutable"], &[]);
    ends_at_once("x");
}
