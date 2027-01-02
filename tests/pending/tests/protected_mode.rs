use std::net::UdpSocket;
use support::{Connection, OK, OwnServer, array, request, run, start_server_with};

const SETTING: &str = "protected-mode";
const PONG: &[u8] = b"+PONG\r\n";
const NO_LOGIN: &[u8] = b"-NOAUTH Authentication required.\r\n";
const PASSWORD: &[(&str, &str)] = &[("PASSWORD", "secret")];
const OPEN: &[&str] = &["--bind", "0.0.0.0"];
const DENIED: &[u8] = b"-DENIED Running in protected mode because protected mode is enabled and \
    no password is set for the default user. In this mode connections are only accepted from the \
    loopback interface. If you want to connect from external computers, you may adopt one of the \
    following solutions: 1) Just disable protected mode sending the command 'CONFIG SET \
    protected-mode no' from the loopback interface by connecting from the same host the server is \
    running, however MAKE SURE it's not publicly accessible from internet if you do so. Use CONFIG \
    REWRITE to make this change permanent. 2) Alternatively you can just disable the protected \
    mode by editing the configuration file, and setting the protected mode option to 'no', and \
    then restarting the server. 3) If you started the server manually just for testing, restart it \
    with the '--protected-mode no' option. 4) Set up an authentication password for the default \
    user. NOTE: You only need to do one of the above things in order for the server to start \
    accepting connections from the outside.\r\n";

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

fn start(arguments: &[&str]) -> (OwnServer, Connection) {
    let server = start_server_with(&[OPEN, arguments].concat(), PASSWORD);
    let mut connection = server.connect("first: ");
    run(&mut connection, "AUTH secret", OK);
    (server, connection)
}

fn remove_password(connection: &mut Connection) {
    connection.send(&request(&[b"CONFIG", b"SET", b"requirepass", b""]));
    connection.expect_reply(OK);
}

fn check(server: &OwnServer, address: &str, reply: &[u8]) {
    let mut connection = server.connect_at(address).unwrap();
    run(&mut connection, "PING", reply);
}

fn check_outside(server: &OwnServer, reply: &[u8]) {
    if let Some(address) = outside_address() {
        check(server, &address, reply);
    }
}

fn check_denied(server: &OwnServer) {
    if let Some(address) = outside_address() {
        let mut connection = server.connect_at(&address).unwrap();
        connection.expect_reply(DENIED);
    }
}

fn count_refused(connection: &mut Connection) -> usize {
    connection.send(&request(&[b"INFO", b"stats"]));
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n") {
        head.extend(connection.receive_exactly(1));
    }
    let length: usize = str::from_utf8(&head[1..])
        .unwrap()
        .trim_end()
        .parse()
        .unwrap();
    let info = String::from_utf8(connection.receive_exactly(length + 2)).unwrap();
    let mut counts = info
        .lines()
        .filter_map(|line| line.strip_prefix("rejected_connections:"));
    counts.next().unwrap().parse().unwrap()
}

#[test]
fn without_a_password_only_loopback_is_let_in() {
    let (server, mut connection) = start(&[]);
    run(
        &mut connection,
        &format!("CONFIG GET {SETTING}"),
        &array(&[SETTING, "yes"]),
    );
    check_outside(&server, NO_LOGIN);
    let before = outside_address().map(|address| {
        let mut before = server.connect_at(&address).unwrap();
        run(&mut before, "AUTH secret", OK);
        before
    });
    remove_password(&mut connection);
    check_denied(&server);
    check(&server, "127.0.0.1", PONG);
    check(&server, "127.0.0.2", PONG);
    if let Some(mut before) = before {
        run(&mut before, "PING", PONG);
    }
    let refused = outside_address().iter().count();
    assert_eq!(count_refused(&mut connection), refused);
    run(&mut connection, "CONFIG SET requirepass other", OK);
    check_outside(&server, NO_LOGIN);
}

#[test]
fn a_default_user_without_a_password_is_the_same() {
    let (server, mut connection) = start(&[]);
    run(&mut connection, "ACL SETUSER default nopass", OK);
    check_denied(&server);
    check(&server, "127.0.0.1", PONG);
    run(&mut connection, "ACL SETUSER default off", OK);
    check_denied(&server);
    check(&server, "127.0.0.1", NO_LOGIN);
    run(&mut connection, "ACL SETUSER default on resetpass", OK);
    check_outside(&server, NO_LOGIN);
}

#[test]
fn the_setting_turns_it_off() {
    let (server, mut connection) = start(&["--protected-mode", "no"]);
    run(
        &mut connection,
        &format!("CONFIG GET {SETTING}"),
        &array(&[SETTING, "no"]),
    );
    remove_password(&mut connection);
    check_outside(&server, PONG);
    run(&mut connection, &format!("CONFIG SET {SETTING} yes"), OK);
    check_denied(&server);
    run(&mut connection, &format!("CONFIG SET {SETTING} no"), OK);
    check_outside(&server, PONG);
    let error = b"-ERR CONFIG SET failed (possibly related to argument 'protected-mode') - \
        argument must be 'yes' or 'no'\r\n";
    run(
        &mut connection,
        &format!("CONFIG SET {SETTING} maybe"),
        error,
    );
}

#[test]
fn too_many_clients_are_told_so_first() {
    let (server, mut connection) = start(&[]);
    remove_password(&mut connection);
    run(&mut connection, "CONFIG SET maxclients 1", OK);
    if let Some(address) = outside_address() {
        let mut other = server.connect_at(&address).unwrap();
        other.expect_reply(b"-ERR max number of clients reached\r\n");
    }
    let mut other = server.connect_at("127.0.0.1").unwrap();
    other.expect_reply(b"-ERR max number of clients reached\r\n");
}
