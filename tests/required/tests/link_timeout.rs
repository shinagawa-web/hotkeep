use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, array, free_port, request, run};
use support::{start_server, start_server_with};

const SETTING: &str = "repl-timeout";
const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const SECOND: Duration = Duration::from_secs(1);
const NO_NUMBER: &str = "argument couldn't be parsed into an integer";
const LIMITS: &str = "argument must be between 1 and 2147483647 inclusive";
const OFTEN: [&str; 2] = ["--repl-ping-replica-period", "1"];
const ID: &str = "0123456789012345678901234567890123456789";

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

fn wait_for(connection: &mut Connection, text: &str) -> Duration {
    let start = Instant::now();
    loop {
        let info = info(connection);
        if info.contains(text) {
            return start.elapsed();
        }
        assert!(start.elapsed() < PATIENCE, "no {text} in {info}");
        sleep(PAUSE);
    }
}

fn start_pair(of_primary: &str, of_replica: &str) -> [OwnServer; 2] {
    let primary = start_server_with(&[&OFTEN[..], &["--repl-timeout", of_primary]].concat(), &[]);
    let port = primary.port().to_string();
    let arguments = ["--replicaof", "127.0.0.1", &port, "--repl-timeout"];
    let replica = start_server_with(&[&arguments[..], &[of_replica]].concat(), &[]);
    wait_for(&mut replica.connect("replica: "), "master_link_status:up");
    wait_for(&mut primary.connect("primary: "), "state=online");
    [primary, replica]
}

#[test]
fn read_and_changed() {
    let server = start_server();
    let mut connection = server.connect("");
    let get = format!("CONFIG GET {SETTING}");
    run(&mut connection, &get, &array(&[SETTING, "60"]));
    for value in ["1", "2147483647"] {
        let set = format!("CONFIG SET {SETTING} {value}");
        run(&mut connection, &set, OK);
        run(&mut connection, &get, &array(&[SETTING, value]));
    }
    for (value, reason) in [("0", LIMITS), ("2147483648", LIMITS), ("x", NO_NUMBER)] {
        let start = "-ERR CONFIG SET failed (possibly related to argument";
        let error = format!("{start} '{SETTING}') - {reason}\r\n");
        let set = format!("CONFIG SET {SETTING} {value}");
        run(&mut connection, &set, error.as_bytes());
    }
}

#[test]
fn from_the_file_and_back() {
    let file = format!("hotkeep-link-timeout-{}", free_port().unwrap());
    let path = std::env::temp_dir().join(file);
    fs::write(&path, "repl-timeout 7\n").unwrap();
    let server = start_server_with(&[path.to_str().unwrap()], &[]);
    let mut connection = server.connect("");
    run(
        &mut connection,
        "CONFIG GET repl-timeout",
        &array(&[SETTING, "7"]),
    );
    run(&mut connection, "CONFIG SET repl-timeout 8", OK);
    run(&mut connection, "CONFIG REWRITE", OK);
    let text = fs::read_to_string(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(text.lines().next(), Some("repl-timeout 8"));
}

#[test]
fn a_replica_gives_up_a_silent_primary() {
    let [primary, replica] = start_pair("1000", "2");
    let mut connection = replica.connect("");
    sleep(4 * SECOND);
    assert!(info(&mut connection).contains("master_link_status:up"));
    primary.pause();
    let time = wait_for(&mut connection, "master_link_status:down");
    primary.go_on();
    assert!(time > SECOND && time < 8 * SECOND, "{time:?}");
    wait_for(&mut connection, "master_link_status:up");
}

#[test]
fn a_primary_gives_up_a_silent_replica() {
    let [primary, replica] = start_pair("2", "1000");
    let mut connection = primary.connect("");
    sleep(4 * SECOND);
    assert!(info(&mut connection).contains("connected_slaves:1"));
    replica.pause();
    let time = wait_for(&mut connection, "connected_slaves:0");
    replica.go_on();
    assert!(time > SECOND && time < 8 * SECOND, "{time:?}");
    wait_for(&mut connection, "state=online");
}

#[test]
fn a_change_holds_for_links_that_are_open() {
    let [primary, replica] = start_pair("1000", "1000");
    let mut connection = primary.connect("");
    run(&mut connection, "CONFIG SET repl-timeout 2", OK);
    replica.pause();
    let time = wait_for(&mut connection, "connected_slaves:0");
    replica.go_on();
    assert!(time < 8 * SECOND, "{time:?}");
}

#[test]
fn empty_lines_are_words_of_a_replica_and_sync_needs_none() {
    let primary = start_server_with(&["--repl-timeout", "2"], &[]);
    let mut connection = primary.connect("");
    let [mut old, mut new] = ["old: ", "new: "].map(|name| primary.connect(name));
    old.send(b"SYNC\r\n");
    new.send(b"PSYNC ? -1\r\n");
    for replica in [&mut old, &mut new] {
        let mut line = String::new();
        while !line.starts_with('$') {
            line = read_line(replica);
        }
        replica.receive_exactly(line[1..].parse().unwrap());
    }
    for _ in 0..5 {
        new.send(b"\n");
        sleep(SECOND);
    }
    assert!(info(&mut connection).contains("connected_slaves:2"));
    wait_for(&mut connection, "connected_slaves:1");
    sleep(2 * SECOND);
    assert!(info(&mut connection).contains("connected_slaves:1"));
}

#[test]
fn a_primary_gives_up_a_replica_of_valkey() {
    let primary = start_server_with(&["--repl-timeout", "2"], &[]);
    let mut replica = primary.connect("replica: ");
    let mut connection = primary.connect("");
    replica.send(b"PSYNC ? -1\r\n");
    while !read_line(&mut replica).starts_with("+FULLRESYNC ") {}
    let mut line = String::new();
    while !line.starts_with('$') {
        line = read_line(&mut replica);
    }
    replica.receive_exactly(line[1..].parse().unwrap());
    let confirm = request(&[b"REPLCONF", b"ACK", b"0"]);
    for _ in 0..4 {
        replica.send(&confirm);
        sleep(SECOND);
    }
    assert!(info(&mut connection).contains("connected_slaves:1"));
    let time = wait_for(&mut connection, "connected_slaves:0");
    assert!(time < 8 * SECOND, "{time:?}");
}

fn take_request(client: &mut BufReader<TcpStream>) -> Option<String> {
    let mut line = String::new();
    client.read_line(&mut line).ok()?;
    let count: usize = line.get(1..)?.trim_end().parse().ok()?;
    let words = (0..count).map(|_| {
        let mut line = String::new();
        client.read_line(&mut line).ok()?;
        let mut word = vec![0; line.get(1..)?.trim_end().parse::<usize>().ok()? + 2];
        client.read_exact(&mut word).ok()?;
        Some(String::from_utf8(word).ok()?.trim_end().to_lowercase())
    });
    Some(words.collect::<Option<Vec<_>>>()?.join(" "))
}

#[test]
fn a_replica_gives_up_a_silent_primary_of_valkey() {
    let source = start_server();
    let mut copy = source.connect("copy: ");
    copy.send(b"SYNC\r\n");
    let mut line = String::new();
    while !line.starts_with('$') {
        line = read_line(&mut copy);
    }
    let copy = copy.receive_exactly(line[1..].parse().unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let replica = start_server_with(&["--replicaof", "127.0.0.1", &port], &[]);
    let mut connection = replica.connect("");
    let mut client = BufReader::new(listener.accept().unwrap().0);
    client.get_ref().set_read_timeout(Some(PATIENCE)).unwrap();
    while let Some(words) = take_request(&mut client) {
        let reply = match words.split(' ').next().unwrap() {
            "psync" => break,
            "ping" => "+PONG\r\n",
            "replconf" => "+OK\r\n",
            _ => "-ERR unknown command\r\n",
        };
        client.get_mut().write_all(reply.as_bytes()).unwrap();
    }
    let head = format!("+FULLRESYNC {ID} 0\r\n${}\r\n", copy.len());
    client.get_mut().write_all(head.as_bytes()).unwrap();
    client.get_mut().write_all(&copy).unwrap();
    wait_for(&mut connection, "master_link_status:up");
    run(&mut connection, "CONFIG SET repl-timeout 2", OK);
    let time = wait_for(&mut connection, "master_link_status:down");
    assert!(time < 8 * SECOND, "{time:?}");
}
