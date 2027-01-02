use std::fs;
use support::{Connection, OK, array, free_port, request, run, start_server, start_server_with};

const NAME: &str = "lfu-log-factor";
const NO_NUMBER: &str = "argument couldn't be parsed into an integer";
const LIMITS: &str = "argument must be between 0 and 2147483647 inclusive";
const COUNTED: [&str; 4] = ["--maxmemory-policy", "allkeys-lfu", "--lfu-decay-time", "0"];

fn expect(connection: &mut Connection, value: &str) {
    let line = format!("CONFIG GET {NAME}");
    run(connection, &line, &array(&[NAME, value]));
}

fn choose(connection: &mut Connection, value: &str) {
    run(connection, &format!("CONFIG SET {NAME} {value}"), OK);
}

fn count_after(connection: &mut Connection, calls: usize) -> u32 {
    run(connection, "SET key v", OK);
    connection.send(&request(&[b"GET", b"key"]).repeat(calls));
    connection.expect_reply(&b"$1\r\nv\r\n".repeat(calls));
    connection.send(&request(&[b"OBJECT", b"FREQ", b"key"]));
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    run(connection, "DEL key", b":1\r\n");
    let count = str::from_utf8(&line[1..]).unwrap();
    count.trim_end().parse().unwrap()
}

#[test]
fn read_and_changed() {
    let server = start_server();
    let mut connection = server.connect("");
    expect(&mut connection, "10");
    for value in ["0", "7", "2147483647"] {
        choose(&mut connection, value);
        expect(&mut connection, value);
    }
    for (value, reason) in [
        ("-1", LIMITS),
        ("2147483648", LIMITS),
        ("often", NO_NUMBER),
        ("1.5", NO_NUMBER),
    ] {
        let start = "-ERR CONFIG SET failed (possibly related to argument";
        let error = format!("{start} '{NAME}') - {reason}\r\n");
        let line = format!("CONFIG SET {NAME} {value}");
        run(&mut connection, &line, error.as_bytes());
        expect(&mut connection, "2147483647");
    }
    run(
        &mut connection,
        "CONFIG INFO lfu-log-factor",
        b"*1\r\n*8\r\n$4\r\nname\r\n$14\r\nlfu-log-factor\r\n$4\r\ntype\r\n$7\r\nnumeric\r\n\
          $5\r\nflags\r\n*0\r\n$5\r\nrange\r\n*2\r\n$1\r\n0\r\n$10\r\n2147483647\r\n",
    );
}

#[test]
fn counts_grow_slower_with_a_larger_one() {
    let server = start_server_with(&COUNTED, &[]);
    let mut connection = server.connect("");
    choose(&mut connection, "0");
    assert_eq!(count_after(&mut connection, 100), 105);
    assert_eq!(count_after(&mut connection, 1000), 255);
    choose(&mut connection, "1");
    let fast = count_after(&mut connection, 1000);
    assert!((30..=85).contains(&fast), "{fast}");
    choose(&mut connection, "100");
    let slow = count_after(&mut connection, 1000);
    assert!((6..=25).contains(&slow), "{slow}");
    choose(&mut connection, "2147483647");
    assert_eq!(count_after(&mut connection, 1000), 6);
}

#[test]
fn from_the_file_and_the_arguments() {
    let arguments = [&COUNTED[..], &["--lfu-log-factor", "0"]].concat();
    let server = start_server_with(&arguments, &[]);
    assert_eq!(count_after(&mut server.connect(""), 50), 55);
    let file = format!("hotkeep-log-factor-{}", free_port().unwrap());
    let path = std::env::temp_dir().join(file);
    fs::write(&path, format!("{NAME} 3\n")).unwrap();
    let server = start_server_with(&[path.to_str().unwrap()], &[]);
    let mut connection = server.connect("");
    expect(&mut connection, "3");
    choose(&mut connection, "4");
    run(&mut connection, "CONFIG REWRITE", OK);
    let text = fs::read_to_string(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(text.lines().next(), Some("lfu-log-factor 4"));
}
