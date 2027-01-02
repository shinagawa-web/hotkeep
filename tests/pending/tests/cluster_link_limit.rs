use std::fs;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, array, bulk, free_port, launch_server, request, run, start_cluster,
    start_server, start_server_with,
};

const NAME: &str = "cluster-link-sendbuf-limit";
const LETTER: usize = 1 << 20;
const LETTERS: usize = 20;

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

fn count_closed(connection: &mut Connection) -> usize {
    connection.send(b"CLUSTER INFO\r\n");
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let length: usize = str::from_utf8(&line[1..]).unwrap().trim().parse().unwrap();
    let text = String::from_utf8(connection.receive_exactly(length + 2)).unwrap();
    let start = "total_cluster_links_buffer_limit_exceeded:";
    let found = text.lines().find_map(|line| line.strip_prefix(start));
    found.expect(&text).parse().unwrap()
}

#[test]
fn a_link_with_more_to_send_is_closed() {
    let servers = start_cluster(2);
    let connection = &mut servers[0].connect("");
    assert_eq!(count_closed(connection), 0);
    servers[1].pause();
    let text = vec![b'x'; LETTER];
    let letter = request(&[b"PUBLISH", b"channel", &text]);
    for _ in 0..LETTERS {
        connection.send(&letter);
        connection.expect_reply(b":0\r\n");
    }
    sleep(Duration::from_millis(300));
    assert_eq!(count_closed(connection), 0);
    set(connection, "64mb");
    connection.expect_reply(OK);
    sleep(Duration::from_millis(300));
    assert_eq!(count_closed(connection), 0);
    set(connection, "1mb");
    connection.expect_reply(OK);
    let deadline = Instant::now() + Duration::from_secs(10);
    while count_closed(connection) == 0 {
        assert!(Instant::now() < deadline, "the link stays");
        sleep(Duration::from_millis(10));
    }
    servers[1].go_on();
    let other = &mut servers[1].connect("other: ");
    other.send(b"SUBSCRIBE channel\r\n");
    other.expect_reply(b"*3\r\n$9\r\nsubscribe\r\n$7\r\nchannel\r\n:1\r\n");
    let message = array(&["message", "channel", "after"]);
    loop {
        run(connection, "PUBLISH channel after", b":0\r\n");
        let (received, _) = other.receive_for(Duration::from_millis(100));
        if received.ends_with(&message) {
            break;
        }
        assert!(
            Instant::now() < deadline + Duration::from_secs(10),
            "no new link"
        );
    }
    run(connection, "CONFIG RESETSTAT", OK);
    assert_eq!(count_closed(connection), 0);
}

#[test]
fn shown_written_and_described() {
    with_file("5mb", |connection, expect_file| {
        expect(connection, "5242880");
        for (given, shown, written) in [
            ("10mb", "10485760", "10mb"),
            ("1k", "1000", "1000"),
            ("1KB", "1024", "1kb"),
            (
                "18446744073709551615",
                "18446744073709551615",
                "18446744073709551615",
            ),
            ("", "0", "0"),
        ] {
            set(connection, given);
            connection.expect_reply(OK);
            expect(connection, shown);
            expect_file(written);
        }
    });
    let server = start_server();
    let connection = &mut server.connect("");
    expect(connection, "0");
    for value in ["-1", "x", "1tb"] {
        refuse(connection, value, "argument must be a memory value");
    }
    expect_description(connection, "numeric", &[], &["0", "18446744073709551615"]);
    ends_at_once("-1");
}
