use std::fs;
use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, array, bulk, free_port, launch_server, request, run, start_server,
    start_server_with,
};

const NAME: &str = "tcp-backlog";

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

fn count_taken(port: u16, most: usize) -> usize {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let mut taken = Vec::new();
    while taken.len() < most {
        match TcpStream::connect_timeout(&address, Duration::from_millis(400)) {
            Ok(stream) => taken.push(stream),
            Err(error) => {
                assert_eq!(error.kind(), ErrorKind::TimedOut);
                break;
            }
        }
    }
    taken.len()
}

#[test]
fn as_many_clients_wait_as_chosen() {
    for (value, wanted) in [("0", 1), ("3", 4), ("50", 51)] {
        let server = start_server_with(&[&format!("--{NAME}"), value], &[]);
        run(&mut server.connect(""), "PING", b"+PONG\r\n");
        server.pause();
        let taken = count_taken(server.port(), 60);
        server.go_on();
        assert_eq!(taken, wanted, "{value}");
    }
}

#[test]
fn a_new_port_has_the_same_length() {
    let server = start_server_with(&[&format!("--{NAME}"), "3"], &[]);
    let port = free_port().unwrap();
    run(
        &mut server.connect(""),
        &format!("CONFIG SET port {port}"),
        OK,
    );
    server.pause();
    let taken = count_taken(port, 60);
    server.go_on();
    assert_eq!(taken, 4);
}

#[test]
fn a_unix_socket_has_the_same_length() {
    let path = std::env::temp_dir().join(format!("hotkeep-{NAME}-{}", free_port().unwrap()));
    let words = ["--unixsocket", path.to_str().unwrap(), "--tcp-backlog", "0"];
    let server = start_server_with(&words, &[]);
    run(&mut server.connect(""), "PING", b"+PONG\r\n");
    let connect = || std::os::unix::net::UnixStream::connect(&path).unwrap();
    server.pause();
    let _first = connect();
    std::thread::scope(|scope| {
        let second = scope.spawn(connect);
        sleep(Duration::from_millis(200));
        let waits = !second.is_finished();
        server.go_on();
        assert!(waits, "a second client does not wait");
    });
}

#[test]
fn it_cannot_change_while_the_server_runs() {
    let server = start_server();
    let connection = &mut server.connect("");
    expect(connection, "511");
    for value in ["5", "511", "x"] {
        refuse(connection, value, "can't set immutable config");
    }
    expect_description(connection, "numeric", &["immutable"], &["0", "2147483647"]);
    with_file("77", |connection, expect_file| {
        expect(connection, "77");
        expect_file("77");
    });
    expect(
        &mut start_server_with(&["--tcp-backlog", "2147483647"], &[]).connect(""),
        "2147483647",
    );
    for value in ["-1", "x", "5k", "2147483648"] {
        ends_at_once(value);
    }
}
