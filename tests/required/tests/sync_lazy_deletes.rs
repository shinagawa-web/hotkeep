use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, request, run, start_server};

// Valkey sends empty lines while the copy is not ready.
fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim().to_string()
}

fn follow(server: &OwnServer) -> Connection {
    let mut connection = server.connect("replica: ");
    connection.send(b"SYNC\r\n");
    let mut line = String::new();
    while line.is_empty() {
        line = read_line(&mut connection);
    }
    connection.receive_exactly(line[1..].parse().unwrap());
    wait_until_followed(server);
    connection
}

// Right after the copy the server can still see it as not done.
fn wait_until_followed(server: &OwnServer) {
    let mut client = server.connect("info: ");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        client.send(b"INFO replication\r\n");
        let length: usize = read_line(&mut client)[1..].parse().unwrap();
        let info = client.receive_exactly(length + 2).to_vec();
        if String::from_utf8(info).unwrap().contains("state=online") {
            return;
        }
        assert!(Instant::now() < deadline, "the replica is not online");
        sleep(Duration::from_millis(5));
    }
}

fn read_change(connection: &mut Connection) -> String {
    loop {
        let count = read_line(connection)[1..].parse().unwrap();
        let mut words = Vec::new();
        for _ in 0..count {
            read_line(connection);
            words.push(read_line(connection));
        }
        words[0].make_ascii_uppercase();
        if words[0] != "PING" {
            return words.join(" ");
        }
    }
}

fn read_until_end(replica: &mut Connection, client: &mut Connection) -> Vec<String> {
    run(client, "SET stream:end 1", OK);
    let mut changes = Vec::new();
    while changes.last().is_none_or(|last| last != "SET stream:end 1") {
        changes.push(read_change(replica));
    }
    changes.pop();
    assert_eq!(changes.remove(0), "SELECT 0");
    changes
}

const ONE: &[u8] = b":1\r\n";

fn compare(value: &str, removal: &str) {
    let server = start_server();
    let mut client = server.connect("client: ");
    run(&mut client, "SET text:old hello", OK);
    client.send(b"DUMP text:old\r\n");
    let length: usize = read_line(&mut client)[1..].parse().unwrap();
    let dump = client.receive_exactly(length + 2)[..length].to_vec();
    let line = format!("CONFIG SET lazyfree-lazy-server-del {value}");
    run(&mut client, &line, OK);
    let mut replica = follow(&server);
    run(&mut client, "SADD lazy:set a", ONE);
    run(&mut client, "SPOP lazy:set 5", b"*1\r\n$1\r\na\r\n");
    run(&mut client, "SET lazy:text 1", OK);
    let words = [
        &b"RESTORE"[..],
        b"lazy:text",
        b"1",
        &dump,
        b"REPLACE",
        b"ABSTTL",
    ];
    client.send(&request(&words));
    assert_eq!(read_line(&mut client), "+OK");
    run(&mut client, "SET lazy:text 1", OK);
    run(&mut client, "DEL lazy:text", ONE);
    let expected = [
        "SADD lazy:set a",
        &format!("{removal} lazy:set"),
        "SET lazy:text 1",
        &format!("{removal} lazy:text"),
        "SET lazy:text 1",
        "DEL lazy:text",
    ];
    assert_eq!(read_until_end(&mut replica, &mut client), expected);
}

#[test]
fn the_setting_chooses_how_a_removed_key_is_sent() {
    compare("no", "DEL");
    compare("yes", "UNLINK");
}

#[test]
fn the_setting_is_on_from_the_start() {
    let server = start_server();
    let mut client = server.connect("client: ");
    for value in ["yes", "no"] {
        let reply = format!(
            "*2\r\n$24\r\nlazyfree-lazy-server-del\r\n${}\r\n{value}\r\n",
            value.len()
        );
        run(
            &mut client,
            "CONFIG GET lazyfree-lazy-server-del",
            reply.as_bytes(),
        );
        run(&mut client, "CONFIG SET lazyfree-lazy-server-del no", OK);
    }
    let error = b"-ERR CONFIG SET failed (possibly related to argument \
        'lazyfree-lazy-server-del') - argument must be 'yes' or 'no'\r\n";
    run(&mut client, "CONFIG SET lazyfree-lazy-server-del 1", error);
}
