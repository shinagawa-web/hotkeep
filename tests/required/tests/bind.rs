use std::io::ErrorKind;
use std::net::{TcpListener, UdpSocket};
use std::process::ExitStatus;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, OwnServer, bulk, free_port, get, launch_server, run, set,
    start_server, start_server_with,
};

const TIMEOUT: Duration = Duration::from_secs(5);
const PASSWORD: &[(&str, &str)] = &[("PASSWORD", "secret")];
const NO_LOGIN: &[u8] = b"-NOAUTH Authentication required.\r\n";
const PONG: &[u8] = b"+PONG\r\n";
const LOOPBACK: &str = "127.0.0.1";
const OTHER_LOOPBACK: &str = "127.0.0.2";
const OF_ANOTHER_MACHINE: &str = "203.0.113.7";

fn outside_address() -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
    let found = socket
        .connect("192.0.2.1:9")
        .and_then(|()| socket.local_addr());
    let address = found.ok().map(|address| address.ip());
    let address = address.filter(|address| !address.is_loopback() && !address.is_unspecified());
    if address.is_none() {
        println!("this machine has only loopback addresses");
    }
    address.map(|address| address.to_string())
}

fn wait_for<T>(server: &OwnServer, mut result: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(result) = result() {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "nothing happened on port {}",
            server.port()
        );
        sleep(Duration::from_millis(5));
    }
}

fn reach(server: &OwnServer, address: &str) -> Connection {
    wait_for(server, || server.connect_at(address).ok())
}

fn check_answers(server: &OwnServer, address: &str) {
    run(&mut reach(server, address), "PING", PONG);
}

fn check_refused(server: &OwnServer, address: &str) {
    let error = server.connect_at(address).err().map(|error| error.kind());
    assert_eq!(error, Some(ErrorKind::ConnectionRefused), "{address}");
}

fn check_ends(arguments: &[&str]) {
    println!("the arguments are {arguments:?}");
    let server = launch_server(free_port().unwrap(), arguments, PASSWORD);
    let status: ExitStatus = wait_for(&server, || server.ended());
    assert!(!status.success(), "{status}");
}

#[test]
fn without_bind_only_loopback_answers() {
    let server = start_server();
    check_answers(&server, LOOPBACK);
    check_refused(&server, OTHER_LOOPBACK);
    if let Some(outside) = outside_address() {
        check_refused(&server, &outside);
    }
}

#[test]
fn one_address() {
    let server = start_server_with(&["--bind", OTHER_LOOPBACK], &[]);
    check_answers(&server, OTHER_LOOPBACK);
    check_refused(&server, LOOPBACK);
}

#[test]
fn two_addresses_share_the_data() {
    let server = start_server_with(&["--bind", LOOPBACK, OTHER_LOOPBACK], &[]);
    set(&mut reach(&server, LOOPBACK), b"key", b"value");
    get(&mut reach(&server, OTHER_LOOPBACK), b"key", &bulk(b"value"));
    check_refused(&server, "127.0.0.3");
}

#[test]
fn an_ipv6_address() {
    if TcpListener::bind("[::1]:0").is_err() {
        println!("this machine has no IPv6");
        return check_ends(&["--bind", "::1"]);
    }
    let server = start_server_with(&["--bind", "::1"], &[]);
    check_answers(&server, "::1");
    check_refused(&server, LOOPBACK);
}

#[test]
fn every_address_with_a_password() {
    let server = start_server_with(&["--bind", "0.0.0.0"], PASSWORD);
    let outside = outside_address().unwrap_or(OTHER_LOOPBACK.into());
    for address in [LOOPBACK, &outside] {
        let mut connection = reach(&server, address);
        get(&mut connection, b"key", NO_LOGIN);
        run(&mut connection, "AUTH secret", OK);
        get(&mut connection, b"key", MISSING);
    }
}

#[test]
fn without_a_password_no_client_outside_reaches_the_data() {
    let Some(outside) = outside_address() else {
        return;
    };
    for address in ["0.0.0.0", &outside] {
        let server = launch_server(free_port().unwrap(), &["--bind", address], &[]);
        let connection = wait_for(&server, || match server.ended() {
            Some(status) => Some(Err(status)),
            None => server.connect_at(&outside).ok().map(Ok),
        });
        match connection {
            Ok(mut connection) => {
                connection.send_if_taken(b"*2\r\n$3\r\nGET\r\n$3\r\nkey\r\n");
                let (reply, closed) = connection.receive_for(TIMEOUT);
                let refused = reply.is_empty() || reply.starts_with(b"-DENIED ");
                assert!(closed && refused, "\"{}\"", reply.escape_ascii());
            }
            Err(status) => assert!(!status.success(), "{status}"),
        }
    }
}

#[test]
fn an_address_of_another_machine_ends_the_server() {
    check_ends(&["--bind", OF_ANOTHER_MACHINE]);
    check_ends(&["--bind", LOOPBACK, OF_ANOTHER_MACHINE]);
}

#[test]
fn no_address_ends_the_server() {
    check_ends(&["--bind"]);
    check_ends(&["--bind", ""]);
    check_ends(&["--bind", "no-address"]);
}

#[test]
fn two_servers_share_a_port() {
    let first = start_server_with(&["--bind", LOOPBACK], &[]);
    let second = launch_server(first.port(), &["--bind", OTHER_LOOPBACK], &[]);
    set(&mut reach(&first, LOOPBACK), b"key", b"one");
    set(&mut reach(&second, OTHER_LOOPBACK), b"key", b"two");
    get(&mut reach(&first, LOOPBACK), b"key", &bulk(b"one"));
    get(&mut reach(&second, OTHER_LOOPBACK), b"key", &bulk(b"two"));
}
