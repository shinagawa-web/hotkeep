use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};
use support::{Connection, OK, array, get, request, run, start_server, start_server_with};

const NAME: &str = "rdb-version-check";
const WRONG: &[u8] = b"-ERR DUMP payload version or checksum are wrong\r\n";
const LATER: &[u8] = b"\x00\x03bar\xde\x00\x0fYUza\xd3\xec\xe0";
const PATIENCE: Duration = Duration::from_secs(10);

fn set(connection: &mut Connection, value: &str) {
    run(connection, &format!("CONFIG SET {NAME} {value}"), OK);
}

fn expect(connection: &mut Connection, value: &str) {
    let shown = array(&[NAME, value]);
    run(connection, &format!("CONFIG GET {NAME}"), &shown);
}

fn restore(connection: &mut Connection, bytes: &[u8], reply: &[u8]) {
    connection.send(&request(&[b"RESTORE", b"key", b"0", bytes, b"REPLACE"]));
    connection.expect_reply(reply);
}

fn with_version(version: u16) -> Vec<u8> {
    [b"\x00\x03bar", &version.to_le_bytes()[..], &[1; 8]].concat()
}

#[test]
fn other_versions_are_read_only_when_relaxed() {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let mut connection = server.connect("versions: ");
    expect(&mut connection, "strict");
    restore(&mut connection, LATER, WRONG);
    run(&mut connection, "DEBUG SET-SKIP-CHECKSUM-VALIDATION 1", OK);
    for (value, others) in [("strict", WRONG), ("Relaxed", OK)] {
        set(&mut connection, value);
        expect(&mut connection, &value.to_lowercase());
        for version in [1, 11, 80, 81] {
            restore(&mut connection, &with_version(version), OK);
        }
        for version in [12, 79, 82, 222, u16::MAX] {
            restore(&mut connection, &with_version(version), others);
        }
        restore(&mut connection, &with_version(0), WRONG);
    }
}

#[test]
fn the_sum_is_still_compared() {
    let server = start_server_with(&["--rdb-version-check", "relaxed"], &[]);
    let mut connection = server.connect("sums: ");
    expect(&mut connection, "relaxed");
    restore(&mut connection, LATER, OK);
    get(&mut connection, b"key", b"$3\r\nbar\r\n");
    let damaged = [&LATER[..LATER.len() - 1], b"x"].concat();
    restore(&mut connection, &damaged, WRONG);
}

#[test]
fn another_word_is_refused_and_changes_nothing() {
    let server = start_server();
    let mut connection = server.connect("words: ");
    let error = b"-ERR CONFIG SET failed (possibly related to argument 'rdb-version-check') - \
                  argument(s) must be one of the following: strict, relaxed\r\n";
    let line = "CONFIG SET maxmemory 100mb rdb-version-check loose";
    run(&mut connection, line, error);
    expect(&mut connection, "strict");
    let shown = array(&["maxmemory", "0"]);
    run(&mut connection, "CONFIG GET maxmemory", &shown);
    let described = "*1\r\n*8\r\n$4\r\nname\r\n$17\r\nrdb-version-check\r\n$4\r\ntype\r\n\
                     $4\r\nenum\r\n$5\r\nflags\r\n*0\r\n$6\r\nvalues\r\n\
                     *2\r\n$6\r\nstrict\r\n$7\r\nrelaxed\r\n";
    run(
        &mut connection,
        &format!("CONFIG INFO {NAME}"),
        described.as_bytes(),
    );
}

#[test]
fn the_value_is_written_to_the_file() {
    let path = std::env::temp_dir().join(format!("version-{}.conf", std::process::id()));
    std::fs::write(&path, "rdb-version-check relaxed\n").unwrap();
    let server = start_server_with(&[path.to_str().unwrap()], &[]);
    let mut connection = server.connect("file: ");
    expect(&mut connection, "relaxed");
    set(&mut connection, "strict");
    run(&mut connection, "CONFIG REWRITE", OK);
    let written = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(
        written.starts_with("rdb-version-check strict\n"),
        "{written}"
    );
}

fn accept(listener: &TcpListener) -> BufReader<TcpStream> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Ok((stream, _)) = listener.accept() {
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(PATIENCE)).unwrap();
            return BufReader::new(stream);
        }
        assert!(Instant::now() < deadline, "the replica does not connect");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn read_line(stream: &mut BufReader<TcpStream>) -> String {
    let mut line = String::new();
    stream.read_line(&mut line).unwrap();
    line.trim_end().into()
}

// Hotkeep first asks for a copy in its own form and then, as Valkey does, for a file.
fn answer(stream: &mut BufReader<TcpStream>, file: &[u8]) {
    loop {
        let count: usize = read_line(stream)[1..].parse().unwrap();
        let mut words = Vec::new();
        for _ in 0..count {
            read_line(stream);
            words.push(read_line(stream));
        }
        let reply = match &*words[0] {
            "PING" => "+PONG\r\n".into(),
            "REPLCONF" => "+OK\r\n".into(),
            "PSYNC" => format!("+FULLRESYNC {} 100\r\n${}\r\n", "a".repeat(40), file.len()),
            _ => "-ERR unknown command\r\n".into(),
        };
        stream.get_mut().write_all(reply.as_bytes()).unwrap();
        if words[0] == "PSYNC" {
            stream.get_mut().write_all(file).unwrap();
            return;
        }
    }
}

fn copy(start: &[u8], check: &str) -> bool {
    let server = start_server_with(&["--rdb-version-check", check], &[]);
    let mut connection = server.connect("copy: ");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    run(&mut connection, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
    let file = [
        start,
        b"\xfe\x00\xfb\x01\x00\x00\x03key\x03bar\xff\0\0\0\0\0\0\0\0",
    ];
    let mut link = accept(&listener);
    answer(&mut link, &file.concat());
    // The replica that takes the file confirms it, the other one leaves.
    let mut line = String::new();
    let is_taken = link.read_line(&mut line).is_ok_and(|length| length > 0);
    if is_taken {
        get(&mut connection, b"key", b"$3\r\nbar\r\n");
    }
    is_taken
}

#[test]
fn files_of_other_versions_are_taken_only_when_relaxed() {
    for start in [b"VALKEY987", b"REDIS0012"] {
        assert!(!copy(start, "strict"), "{}", start.escape_ascii());
        assert!(copy(start, "relaxed"), "{}", start.escape_ascii());
    }
    assert!(copy(b"VALKEY080", "strict"));
    assert!(!copy(b"VALKEY000", "relaxed"));
}
