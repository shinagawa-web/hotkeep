use std::io::ErrorKind;
use std::net::{IpAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, OwnServer, array, free_port, launch_server, request, run, start_server,
    start_server_with,
};

const AWAY: &str = "203.0.113.7";
const NO_ADDRESS: &str = "Failed to bind to specified addresses.";

fn set(connection: &mut Connection, words: &[&str]) -> String {
    let words: Vec<_> = ["CONFIG", "SET"].iter().chain(words).collect();
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    connection.send(&request(&words));
    let mut reply = String::new();
    while !reply.ends_with("\r\n") {
        reply.push(connection.receive_exactly(1)[0].into());
    }
    reply
}

fn change(connection: &mut Connection, words: &[&str]) {
    assert_eq!(set(connection, words), "+OK\r\n", "{words:?}");
}

fn refuse(connection: &mut Connection, words: &[&str]) {
    let start = "-ERR CONFIG SET failed (possibly related to argument 'bind') - ";
    let wanted = format!("{start}{NO_ADDRESS}\r\n");
    assert_eq!(set(connection, words), wanted, "{words:?}");
}

fn expect(connection: &mut Connection, value: &str) {
    run(connection, "CONFIG GET bind", &array(&["bind", value]));
}

fn reaches(address: &str, port: u16) -> bool {
    let address: IpAddr = address.parse().unwrap();
    match TcpStream::connect((address, port)) {
        Ok(_) => true,
        Err(error) => {
            assert_eq!(error.kind(), ErrorKind::ConnectionRefused, "{address}");
            false
        }
    }
}

fn has_new_addresses() -> bool {
    TcpListener::bind("[::1]:0").is_ok()
}

fn start(addresses: &[&str]) -> OwnServer {
    start_server_with(&[&["--bind"], addresses].concat(), &[])
}

fn ends(arguments: &[&str]) -> String {
    let server = launch_server(free_port().unwrap(), arguments, &[("PASSWORD", "secret")]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Some(status) = server.ended() {
            assert!(!status.success(), "{arguments:?}");
            return server.log();
        }
        sleep(Duration::from_millis(10));
    }
    panic!("the server runs with {arguments:?}");
}

#[test]
fn at_the_start() {
    for addresses in [&["127.0.0.1", "-::1"][..], &["127.0.0.1 -::1"]] {
        let server = start(addresses);
        let mut connection = server.connect("loopback: ");
        expect(&mut connection, "127.0.0.1 -::1");
        assert!(reaches("127.0.0.1", server.port()));
        assert!(!has_new_addresses() || reaches("::1", server.port()));
    }
    let server = start(&["-127.0.0.2", "127.0.0.1"]);
    expect(&mut server.connect("two: "), "-127.0.0.2 127.0.0.1");
    assert!(reaches("127.0.0.2", server.port()));
}

#[test]
fn with_a_password_at_the_start() {
    let away = format!("-{AWAY}");
    for addresses in [
        &["*"][..],
        &["*", "-::*"],
        &["127.0.0.1", &away],
        &["-0.0.0.0"],
    ] {
        let password = [("PASSWORD", "secret")];
        let server = start_server_with(&[&["--bind"], addresses].concat(), &password);
        let mut connection = server.connect("password: ");
        run(&mut connection, "AUTH secret", OK);
        expect(&mut connection, &addresses.join(" "));
        let is_every = addresses[0] != "127.0.0.1";
        assert_eq!(
            reaches("127.0.0.3", server.port()),
            is_every,
            "{addresses:?}"
        );
        let has_new = addresses.contains(&"-::*") && has_new_addresses();
        assert!(!has_new || reaches("::1", server.port()));
    }
}

#[test]
fn no_address_to_listen_on() {
    let away = format!("-{AWAY}");
    ends(&["--bind", &away]);
    ends(&["--bind", "127.0.0.1", AWAY]);
    ends(&["--bind", "127.0.0.1", "-no-such-name.invalid"]);
    ends(&["--bind", ""]);
}

#[test]
fn while_it_runs() {
    let server = start_server();
    let port = server.port();
    let mut connection = server.connect("change: ");
    change(&mut connection, &["bind", "127.0.0.1 -::1"]);
    expect(&mut connection, "127.0.0.1 -::1");
    assert!(!has_new_addresses() || reaches("::1", port));
    change(&mut connection, &["bind", "-127.0.0.2 127.0.0.1"]);
    expect(&mut connection, "-127.0.0.2 127.0.0.1");
    assert!(reaches("127.0.0.2", port));
    let new = free_port().unwrap();
    change(&mut connection, &["bind", "127.0.0.1 -::1"]);
    change(&mut connection, &["port", &new.to_string()]);
    expect(&mut connection, "127.0.0.1 -::1");
    assert!(reaches("127.0.0.1", new) && !reaches("127.0.0.1", port));
    for wrong in [
        "127.0.0.1 -127.0.0.1",
        "127.0.0.1  127.0.0.2",
        "127.0.0.1 -no-such-name.invalid",
        " 127.0.0.1",
    ] {
        refuse(&mut connection, &["bind", wrong]);
        expect(&mut connection, "127.0.0.1 -::1");
    }
    assert!(reaches("127.0.0.1", new));
}

#[test]
fn a_taken_port_is_an_error_with_a_minus_too() {
    let server = start_server();
    let mut connection = server.connect("taken: ");
    let _other = TcpListener::bind(("127.0.0.2", server.port())).unwrap();
    refuse(&mut connection, &["bind", "127.0.0.1 -127.0.0.2"]);
    expect(&mut connection, "127.0.0.1");
}

#[test]
fn while_it_runs_with_a_password() {
    let server = start_server();
    let port = server.port();
    let mut connection = server.connect("every: ");
    let away = format!("127.0.0.1 -{AWAY}");
    change(&mut connection, &["requirepass", "secret", "bind", &away]);
    expect(&mut connection, &away);
    assert!(!reaches("127.0.0.3", port));
    for every in ["*", "* -::*", "-*", "-0.0.0.0"] {
        change(&mut connection, &["bind", every]);
        expect(&mut connection, every);
        assert!(reaches("127.0.0.3", port), "{every}");
        let has_new = every.contains("::") && has_new_addresses();
        assert!(!has_new || reaches("::1", port));
    }
    refuse(&mut connection, &["bind", "0.0.0.0 *"]);
    change(&mut connection, &["bind", "127.0.0.1"]);
    assert!(!reaches("127.0.0.3", port));
}

#[test]
fn only_hotkeep_wants_a_password() {
    let server = start_server();
    let mut connection = server.connect("rule: ");
    connection.send(&request(&[b"INFO", b"server"]));
    let (information, _) = connection.receive_for(Duration::from_millis(200));
    if String::from_utf8_lossy(&information).contains("server_name:valkey") {
        return;
    }
    let away = format!("-{AWAY}");
    for address in ["*", "-::*", &away] {
        let reply = set(&mut connection, &["bind", &format!("127.0.0.1 {address}")]);
        assert!(reply.contains("set a password"), "{reply}");
        let words = ["--bind", "127.0.0.1", address];
        let server = launch_server(free_port().unwrap(), &words, &[]);
        while server.ended().is_none() {
            sleep(Duration::from_millis(10));
        }
        assert!(server.log().contains("PASSWORD"), "{}", server.log());
    }
    refuse(&mut connection, &["requirepass", "secret", "bind", &away]);
    expect(&mut connection, "127.0.0.1");
    assert!(reaches("127.0.0.1", server.port()));
}

#[test]
fn the_file_gets_them() {
    let name = format!("bind-with-a-minus-{}.conf", free_port().unwrap());
    let path: PathBuf = std::env::temp_dir().join(name);
    std::fs::write(&path, "bind 127.0.0.1 -::1\n").unwrap();
    let server = start_server_with(&[path.to_str().unwrap()], &[]);
    let mut connection = server.connect("file: ");
    change(&mut connection, &["bind", "-127.0.0.2 127.0.0.1"]);
    run(&mut connection, "CONFIG REWRITE", OK);
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(
        text.lines().any(|line| line == "bind -127.0.0.2 127.0.0.1"),
        "{text}"
    );
}
