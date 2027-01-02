use std::net::{IpAddr, TcpStream};
use std::thread::sleep;
use std::time::{Duration, Instant};
use std::{env, fs};
use support::{
    Connection, OK, array, free_port, launch_server, request, run, start_server, start_server_with,
};

const NO_ADDRESS: &str = "Failed to bind to specified addresses.";

fn set(connection: &mut Connection, value: &str) {
    connection.send(&request(&[b"CONFIG", b"SET", b"bind", value.as_bytes()]));
}

fn change(connection: &mut Connection, value: &str) {
    set(connection, value);
    connection.expect_reply(OK);
    expect(connection, value);
}

fn refuse(connection: &mut Connection, value: &str) {
    set(connection, value);
    let start = "-ERR CONFIG SET failed (possibly related to argument 'bind') - ";
    connection.expect_reply(format!("{start}{NO_ADDRESS}\r\n").as_bytes());
}

fn expect(connection: &mut Connection, value: &str) {
    run(connection, "CONFIG GET bind", &array(&["bind", value]));
}

fn reaches(address: &str, port: u16) -> bool {
    let address: IpAddr = address.parse().unwrap();
    TcpStream::connect((address, port)).is_ok()
}

fn ends(addresses: &[&str]) {
    let arguments = [&["--bind"], addresses].concat();
    let server = launch_server(free_port().unwrap(), &arguments, &[]);
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if let Some(status) = server.ended() {
            return assert!(!status.success(), "{addresses:?}");
        }
        sleep(Duration::from_millis(10));
    }
    panic!("the server runs with {addresses:?}");
}

#[test]
fn names_at_the_start() {
    for addresses in [
        &["localhost"][..],
        &["-localhost"],
        &["LocalHost"],
        &["localhost", "127.0.0.2"],
        &["127.0.0.2 localhost"],
    ] {
        let server = start_server_with(&[&["--bind"], addresses].concat(), &[]);
        expect(&mut server.connect("name: "), &addresses.join(" "));
        assert!(reaches("127.0.0.1", server.port()), "{addresses:?}");
        let has_second = addresses.join(" ").contains("127.0.0.2");
        assert_eq!(reaches("127.0.0.2", server.port()), has_second);
        assert!(!reaches("127.0.0.3", server.port()));
    }
}

#[test]
fn names_nobody_has_end_the_server() {
    ends(&["no-such-name.invalid"]);
    ends(&["127.0.0.1", "-no-such-name.invalid"]);
    ends(&["localhost", "127.0.0.1"]);
}

#[test]
fn names_while_it_runs() {
    let server = start_server();
    let connection = &mut server.connect("change: ");
    change(connection, "localhost");
    change(connection, "127.0.0.2 -localhost");
    assert!(reaches("127.0.0.2", server.port()));
    for wrong in [
        "localhost 127.0.0.1",
        "localhost LOCALHOST",
        "no-such-name.invalid",
        "localhost -no-such-name.invalid",
    ] {
        refuse(connection, wrong);
        expect(connection, "127.0.0.2 -localhost");
    }
    change(connection, "LOCALHOST");
    assert!(!reaches("127.0.0.2", server.port()));
    assert!(reaches("127.0.0.1", server.port()));
}

#[test]
fn names_in_the_file() {
    let name = format!("bind-with-names-{}.conf", free_port().unwrap());
    let path = env::temp_dir().join(name);
    fs::write(&path, "bind 127.0.0.2 localhost\n").unwrap();
    let server = start_server_with(&[path.to_str().unwrap()], &[]);
    let connection = &mut server.connect("file: ");
    change(connection, "localhost 127.0.0.3");
    run(connection, "CONFIG REWRITE", OK);
    let text = fs::read_to_string(&path).unwrap();
    fs::remove_file(&path).unwrap();
    let mut lines = text.lines();
    assert!(
        lines.any(|line| line == "bind localhost 127.0.0.3"),
        "{text}"
    );
}
