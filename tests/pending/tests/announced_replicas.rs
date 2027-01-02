use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, array, free_port, request, run};
use support::{start_server, start_server_with};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const HOSTS: [&str; 2] = ["replica-announce-ip", "slave-announce-ip"];
const PORTS: [&str; 2] = ["replica-announce-port", "slave-announce-port"];
const SWITCH: &str = "replica-announced";
const NO_NUMBER: &str = "argument couldn't be parsed into an integer";
const LIMITS: &str = "argument must be between 0 and 65535 inclusive";
const NO_SWITCH: &str = "argument must be 'yes' or 'no'";
const NOT_A_REPLICA: &[u8] = b"-ERR FAILOVER target HOST and PORT is not a replica.\r\n";

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn info(connection: &mut Connection) -> String {
    connection.send(&request(&[b"INFO", b"replication"]));
    let length: usize = read_line(connection)[1..].parse().unwrap();
    String::from_utf8(connection.receive_exactly(length + 2)).unwrap()
}

fn wait_for(connection: &mut Connection, text: &str) -> String {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let info = info(connection);
        if info.contains(text) {
            return info;
        }
        assert!(Instant::now() < deadline, "no {text} in {info}");
        sleep(PAUSE);
    }
}

fn expect(connection: &mut Connection, names: &[&str], value: &str) {
    for name in names {
        let line = format!("CONFIG GET {name}");
        run(connection, &line, &array(&[name, value]));
    }
}

fn change(connection: &mut Connection, name: &str, value: &str) {
    let words = ["CONFIG", "SET", name, value].map(str::as_bytes);
    connection.send(&request(&words));
    connection.expect_reply(OK);
}

fn follow(primary: &OwnServer, arguments: &[&str]) -> OwnServer {
    let port = primary.port().to_string();
    let first = ["--replicaof", "127.0.0.1", &port];
    start_server_with(&[&first, arguments].concat(), &[])
}

fn hosts_and_ports(connection: &mut Connection) -> Vec<String> {
    connection.send(b"ROLE\r\n");
    assert_eq!(read_line(connection), "*3");
    assert_eq!(read_line(connection), "$6");
    assert_eq!(read_line(connection), "master");
    read_line(connection);
    let count: usize = read_line(connection)[1..].parse().unwrap();
    let mut found = Vec::new();
    for _ in 0..count {
        assert_eq!(read_line(connection), "*3");
        let words = [(); 3].map(|()| {
            read_line(connection);
            read_line(connection)
        });
        found.push(words[..2].join(" "));
    }
    found
}

#[test]
fn read_and_changed_by_all_names() {
    let server = start_server();
    let mut connection = server.connect("");
    expect(&mut connection, &HOSTS, "");
    expect(&mut connection, &PORTS, "0");
    expect(&mut connection, &[SWITCH], "yes");
    for (name, value) in [
        (HOSTS[0], "10.1.2.3"),
        (HOSTS[1], "my host"),
        (HOSTS[0], ""),
    ] {
        change(&mut connection, name, value);
        expect(&mut connection, &HOSTS, value);
    }
    for (name, value) in [(PORTS[0], "4321"), (PORTS[1], "65535"), (PORTS[0], "0")] {
        change(&mut connection, name, value);
        expect(&mut connection, &PORTS, value);
    }
    for value in ["no", "yes"] {
        change(&mut connection, SWITCH, value);
        expect(&mut connection, &[SWITCH], value);
    }
    run(&mut connection, "CONFIG GET slave-announced", b"*0\r\n");
}

#[test]
fn wrong_values_are_refused() {
    let server = start_server();
    let mut connection = server.connect("");
    let start = "-ERR CONFIG SET failed (possibly related to argument";
    for (name, value, reason) in [
        (PORTS[0], "-1", LIMITS),
        (PORTS[1], "65536", LIMITS),
        (PORTS[0], "x", NO_NUMBER),
        (SWITCH, "maybe", NO_SWITCH),
    ] {
        let error = format!("{start} '{name}') - {reason}\r\n");
        let line = format!("CONFIG SET {name} {value}");
        run(&mut connection, &line, error.as_bytes());
    }
}

#[test]
fn the_primary_shows_them() {
    let primary = start_server();
    let mut first = primary.connect("first: ");
    let arguments = [
        "--replica-announce-ip",
        "10.1.2.3",
        "--slave-announce-port",
        "4321",
    ];
    let replica = follow(&primary, &arguments);
    let mut second = replica.connect("second: ");
    wait_for(&mut first, "slave0:ip=10.1.2.3,port=4321,state=online");
    assert_eq!(hosts_and_ports(&mut first), ["10.1.2.3 4321"]);
    wait_for(&mut second, "\r\nreplica_announced:1\r\n");
    change(&mut second, SWITCH, "no");
    wait_for(&mut second, "\r\nreplica_announced:0\r\n");
    assert_eq!(hosts_and_ports(&mut first), ["10.1.2.3 4321"]);
    assert!(!info(&mut first).contains("replica_announced"));
    change(&mut second, HOSTS[1], "");
    change(&mut second, PORTS[0], "0");
    assert_eq!(hosts_and_ports(&mut first), ["10.1.2.3 4321"]);
    run(&mut second, "REPLICAOF NO ONE", OK);
    wait_for(&mut first, "connected_slaves:0");
    let line = format!("REPLICAOF 127.0.0.1 {}", primary.port());
    run(&mut second, &line, OK);
    let place = format!("slave0:ip=127.0.0.1,port={},", replica.port());
    wait_for(&mut first, &place);
}

#[test]
fn a_failover_finds_the_replica_by_them() {
    let primary = start_server();
    let mut first = primary.connect("first: ");
    let replica = follow(&primary, &["--replica-announce-ip", "127.1"]);
    wait_for(&mut first, "slave0:ip=127.1,");
    wait_for(&mut first, "state=online");
    let port = replica.port();
    let line = format!("FAILOVER TO 127.0.0.1 {port}");
    run(&mut first, &line, NOT_A_REPLICA);
    run(&mut first, &format!("FAILOVER TO 127.1 {port}"), OK);
    wait_for(&mut replica.connect("second: "), "role:master");
    let info = wait_for(&mut first, "master_link_status:up");
    let wanted = format!("master_host:127.1\r\nmaster_port:{port}\r\n");
    assert!(info.contains(&wanted), "{info}");
}

fn take_request(client: &mut BufReader<TcpStream>) -> Vec<String> {
    let mut line = String::new();
    client.read_line(&mut line).unwrap();
    let count: usize = line[1..].trim_end().parse().unwrap();
    let words = (0..count).map(|_| {
        let mut line = String::new();
        client.read_line(&mut line).unwrap();
        let mut word = vec![0; line[1..].trim_end().parse::<usize>().unwrap() + 2];
        client.read_exact(&mut word).unwrap();
        String::from_utf8(word).unwrap().trim_end().to_lowercase()
    });
    words.collect()
}

#[test]
fn a_primary_of_valkey_is_told() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let arguments = ["--replicaof", "127.0.0.1", &port, "--replica-announce-ip"];
    let more = ["10.1.2.3", "--replica-announce-port", "4321"];
    let _replica = start_server_with(&[&arguments[..], &more].concat(), &[]);
    let mut client = BufReader::new(listener.accept().unwrap().0);
    client.get_ref().set_read_timeout(Some(PATIENCE)).unwrap();
    let mut told = Vec::new();
    loop {
        let words = take_request(&mut client);
        let reply = match &*words[0] {
            "psync" => break,
            "ping" => "+PONG\r\n",
            "replconf" => "+OK\r\n",
            _ => "-ERR unknown command\r\n",
        };
        told.push(words.join(" "));
        client.get_mut().write_all(reply.as_bytes()).unwrap();
    }
    for line in ["ip-address 10.1.2.3", "listening-port 4321"] {
        let line = format!("replconf {line}");
        assert!(told.contains(&line), "no {line} in {told:?}");
    }
}

#[test]
fn from_the_file_and_back() {
    let file = format!("hotkeep-announced-{}", free_port().unwrap());
    let path = std::env::temp_dir().join(file);
    let text = "slave-announce-ip 10.1.2.3\nslave-announce-port 7\nreplica-announced no\n";
    fs::write(&path, text).unwrap();
    let server = start_server_with(&[path.to_str().unwrap()], &[]);
    let mut connection = server.connect("");
    expect(&mut connection, &HOSTS, "10.1.2.3");
    expect(&mut connection, &PORTS, "7");
    expect(&mut connection, &[SWITCH], "no");
    change(&mut connection, HOSTS[0], "10.1.2.4");
    change(&mut connection, PORTS[1], "8");
    run(&mut connection, "CONFIG REWRITE", OK);
    let text = fs::read_to_string(&path).unwrap();
    fs::remove_file(&path).unwrap();
    let lines: Vec<_> = text.lines().take(3).collect();
    let wanted = [
        "replica-announce-ip \"10.1.2.4\"",
        "replica-announce-port 8",
        "replica-announced no",
    ];
    assert_eq!(lines, wanted);
}

#[test]
fn described() {
    let server = start_server();
    let mut connection = server.connect("");
    run(
        &mut connection,
        "CONFIG INFO replica-announced",
        b"*1\r\n*6\r\n$4\r\nname\r\n$17\r\nreplica-announced\r\n$4\r\ntype\r\n$4\r\nbool\r\n\
          $5\r\nflags\r\n*0\r\n",
    );
    run(
        &mut connection,
        "CONFIG INFO replica-announce-ip",
        b"*1\r\n*8\r\n$4\r\nname\r\n$19\r\nreplica-announce-ip\r\n$4\r\ntype\r\n$6\r\nstring\r\n\
          $5\r\nflags\r\n*0\r\n$5\r\nalias\r\n$17\r\nslave-announce-ip\r\n",
    );
    run(
        &mut connection,
        "CONFIG INFO slave-announce-port",
        b"*1\r\n*10\r\n$4\r\nname\r\n$19\r\nslave-announce-port\r\n$4\r\ntype\r\n$7\r\nnumeric\r\n\
          $5\r\nflags\r\n*1\r\n$5\r\nalias\r\n$5\r\nalias\r\n$21\r\nreplica-announce-port\r\n\
          $5\r\nrange\r\n*2\r\n$1\r\n0\r\n$5\r\n65535\r\n",
    );
}
