use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, run, start_server};

// Valkey sends empty lines while the copy is not ready.
fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim().to_string()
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

const KEYS: usize = 40;
const WRITES: usize = 400;

// The writes start while the copy is made, so that some come before its end and some after.
#[test]
fn msetex_keeps_its_name_during_and_after_the_copy() {
    let server = start_server();
    let mut client = server.connect("client: ");
    let text = "x".repeat(200);
    for start in (0..40_000).step_by(200) {
        let pairs = (start..start + 200).map(|number| format!(" kept:{number} {text}"));
        client.send(format!("MSET{}\r\n", pairs.collect::<String>()).as_bytes());
        assert_eq!(read_line(&mut client), "+OK");
    }
    let mut replica = server.connect("replica: ");
    replica.send(b"SYNC\r\n");
    for write in 0..WRITES {
        let pairs = (0..KEYS).map(|key| format!(" text:{key} {write}"));
        let pairs = pairs.collect::<String>();
        client.send(format!("MSETEX {KEYS}{pairs} PXAT 4102444800000\r\n").as_bytes());
        assert_eq!(read_line(&mut client), ":1");
    }
    let mut line = String::new();
    while line.is_empty() {
        line = read_line(&mut replica);
    }
    replica.receive_exactly(line[1..].parse().unwrap());
    wait_until_followed(&server);
    run(&mut client, "SET stream:end 1", OK);
    let mut count = 0;
    loop {
        let change = read_change(&mut replica);
        let words: Vec<_> = change.split(' ').collect();
        match words[0] {
            "SELECT" | "TOUCH" => continue,
            "SET" => break,
            name => assert_eq!(name, "MSETEX", "{change}"),
        }
        let keys: usize = words[1].parse().unwrap();
        assert_eq!(words.len(), 4 + 2 * keys, "{change}");
        assert!(change.ends_with(" PXAT 4102444800000"), "{change}");
        count += 1;
    }
    assert!(count > 0, "no write came after the start of the copy");
}
