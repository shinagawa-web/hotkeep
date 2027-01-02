use support::{Connection, OK, array, request, run, start_server, start_server_with};

const NAME: &str = "availability-zone";

fn ask(connection: &mut Connection, words: &[&str]) -> String {
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    connection.send(&[request(&words), request(&[b"PING"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(b"+PONG\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    String::from_utf8(reply).unwrap()
}

fn set(connection: &mut Connection, zone: &str) {
    connection.send(&request(&[
        b"CONFIG",
        b"SET",
        NAME.as_bytes(),
        zone.as_bytes(),
    ]));
    connection.expect_reply(OK);
}

fn expect(connection: &mut Connection, zone: &str) {
    run(
        connection,
        &format!("CONFIG GET {NAME}"),
        &array(&[NAME, zone]),
    );
    let line = format!("\r\navailability_zone:{zone}\r\n");
    let information = ask(connection, &["INFO", "server"]);
    assert!(information.contains(&line), "{information}");
}

fn count_fields(reply: &str) -> usize {
    let (head, _) = reply.split_once("\r\n").unwrap();
    let count: usize = head[1..].parse().unwrap();
    count / [1, 2][usize::from(head.starts_with('*'))]
}

#[test]
fn hello_shows_the_zone_only_when_there_is_one() {
    let server = start_server();
    let mut connection = server.connect("zone: ");
    expect(&mut connection, "");
    for version in ["2", "3"] {
        let without = ask(&mut connection, &["HELLO", version]);
        assert!(!without.contains("availability_zone"), "{without}");
        for zone in ["eu-west-1a", "a zone é"] {
            set(&mut connection, zone);
            expect_field(&mut connection, version, zone, count_fields(&without) + 1);
        }
        set(&mut connection, "");
        assert_eq!(ask(&mut connection, &["HELLO", version]), without);
    }
}

fn expect_field(connection: &mut Connection, version: &str, zone: &str, count: usize) {
    for words in [&["HELLO", version][..], &["HELLO"]] {
        let with = ask(connection, words);
        let field = format!(
            "$17\r\navailability_zone\r\n${}\r\n{zone}\r\n+PONG\r\n",
            zone.len()
        );
        assert!(with.ends_with(&field), "{with}");
        assert_eq!(count_fields(&with), count);
    }
}

#[test]
fn the_start_gives_a_zone() {
    let server = start_server_with(&["--availability-zone", "first"], &[]);
    let mut connection = server.connect("start: ");
    expect(&mut connection, "first");
}

#[test]
fn a_refused_setting_keeps_the_zone() {
    let server = start_server();
    let mut connection = server.connect("refused: ");
    set(&mut connection, "before");
    let words = ["CONFIG", "SET", NAME, "after", "maxmemory", "x"];
    let reply = ask(&mut connection, &words);
    assert!(
        reply.starts_with("-ERR CONFIG SET failed (possibly related to argument 'maxmemory')"),
        "{reply}"
    );
    expect(&mut connection, "before");
}

#[test]
fn the_zone_is_described_and_written() {
    let path = std::env::temp_dir().join(format!("zone-{}.conf", std::process::id()));
    let file = path.to_str().unwrap();
    std::fs::write(&path, "availability-zone old\n").unwrap();
    let server = start_server_with(&[file], &[]);
    let mut connection = server.connect("written: ");
    let described = "*1\r\n*6\r\n$4\r\nname\r\n$17\r\navailability-zone\r\n$4\r\ntype\r\n\
                     $6\r\nstring\r\n$5\r\nflags\r\n*0\r\n";
    run(
        &mut connection,
        &format!("CONFIG INFO {NAME}"),
        described.as_bytes(),
    );
    expect(&mut connection, "old");
    set(&mut connection, "a new one");
    run(&mut connection, "CONFIG REWRITE", OK);
    let written = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(
        written.starts_with("availability-zone \"a new one\"\n"),
        "{written}"
    );
}

#[test]
fn all_bytes_of_the_zone_stay() {
    let server = start_server();
    let mut connection = server.connect("bytes: ");
    connection.send(&request(&[
        b"CONFIG",
        b"SET",
        NAME.as_bytes(),
        b"a\xff\n\0b",
    ]));
    connection.expect_reply(OK);
    connection.send(&[request(&[b"HELLO"]), request(&[b"PING"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(b"+PONG\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let wanted = b"$17\r\navailability_zone\r\n$5\r\na\xff\n\0b\r\n+PONG\r\n";
    assert!(reply.ends_with(wanted), "{}", reply.escape_ascii());
}
