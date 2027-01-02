use std::fs;
use std::net::TcpStream;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, array, bulk, free_port, launch_server, request, run, start_server,
    start_server_with,
};

const NAME: &str = "max-new-connections-per-cycle";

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

const WATCHING: usize = 16;
const NEW: usize = 300;

fn read_count(connection: &mut Connection) -> usize {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n") {
        head.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&head[1..head.len() - 2]).unwrap();
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    let text = String::from_utf8(text).unwrap();
    let mut lines = text.lines();
    let count = lines.find_map(|line| line.strip_prefix("connected_clients:"));
    count.unwrap().parse().unwrap()
}

/// In how many of the rounds the middle one of the others is answered before half of the new
/// clients are taken. With is_enough the rounds end at the first one.
fn count_early_answers(value: &str, rounds: usize, is_enough: bool) -> usize {
    let server = start_server_with(&[&format!("--{NAME}"), "500"], &[]);
    let mut watching: Vec<_> = (0..WATCHING).map(|_| server.connect("")).collect();
    for connection in &mut watching {
        run(connection, "PING", b"+PONG\r\n");
    }
    set(&mut watching[0], value);
    watching[0].expect_reply(OK);
    expect(&mut watching[0], value);
    let mut early = 0;
    for _ in 0..rounds {
        server.pause();
        let connect = |_| TcpStream::connect(("127.0.0.1", server.port())).unwrap();
        let new: Vec<_> = (0..NEW).map(connect).collect();
        for connection in &mut watching {
            connection.send(&request(&[b"INFO", b"clients"]));
        }
        server.go_on();
        let mut counts: Vec<_> = watching.iter_mut().map(read_count).collect();
        counts.sort_unstable();
        early += usize::from(counts[WATCHING / 2] - WATCHING < NEW / 2);
        if is_enough && early > 0 {
            break;
        }
        drop(new);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            watching[0].send(&request(&[b"INFO", b"clients"]));
            if read_count(&mut watching[0]) == WATCHING {
                break;
            }
            assert!(Instant::now() < deadline, "the new clients stay");
            sleep(Duration::from_millis(5));
        }
    }
    early
}

#[test]
fn others_are_answered_between_new_clients() {
    assert_eq!(count_early_answers("1", 100, true), 1);
    let early = count_early_answers("1000", 10, false);
    assert!(early < 10, "{early}");
}

#[test]
fn it_is_a_number_up_to_1000() {
    let server = start_server();
    let connection = &mut server.connect("");
    expect(connection, "10");
    expect_description(connection, "numeric", &[], &["1", "1000"]);
    for value in ["1", "1000"] {
        set(connection, value);
        connection.expect_reply(OK);
        expect(connection, value);
    }
    for value in ["0", "-1", "1001"] {
        let reason = "argument must be between 1 and 1000 inclusive";
        refuse(connection, value, reason);
    }
    for value in ["", "x", "5k"] {
        let reason = "argument couldn't be parsed into an integer";
        refuse(connection, value, reason);
    }
    expect(connection, "1000");
    with_file("77", |connection, expect_file| {
        expect(connection, "77");
        set(connection, "78");
        connection.expect_reply(OK);
        expect_file("78");
    });
    for value in ["0", "1001", "x"] {
        ends_at_once(value);
    }
}
