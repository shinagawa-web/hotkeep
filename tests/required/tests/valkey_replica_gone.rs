use std::io::{Read, Write};
use std::net::TcpStream;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, set, start_server};

const PATIENCE: Duration = Duration::from_secs(50);
const PAUSE: Duration = Duration::from_millis(200);
const MANY: usize = 8 * 1024 * 1024;

fn read_section(connection: &mut Connection, section: &str) -> String {
    connection.send(&request(&[b"INFO", section.as_bytes()]));
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let length: usize = str::from_utf8(&line[1..line.len() - 2])
        .unwrap()
        .parse()
        .unwrap();
    String::from_utf8(connection.receive_exactly(length + 2)).unwrap()
}

fn read_field(connection: &mut Connection, section: &str, name: &str) -> String {
    let text = read_section(connection, section);
    let mut lines = text.lines();
    let value = lines.find_map(|line| line.strip_prefix(name)?.strip_prefix(':'));
    value.unwrap().into()
}

fn read_memory(connection: &mut Connection) -> usize {
    let memory = read_field(connection, "memory", "used_memory");
    memory.parse().unwrap()
}

#[test]
fn the_list_for_valkey_ends_some_time_after_the_last_replica_left() {
    let server = start_server();
    let mut client = server.connect("client: ");
    let is_valkey = read_section(&mut client, "server").contains("server_name:valkey");
    if is_valkey {
        run(&mut client, "CONFIG SET repl-backlog-ttl 1", OK);
    }
    let before = read_memory(&mut client);
    let mut replica = TcpStream::connect(("127.0.0.1", server.port())).unwrap();
    replica.set_read_timeout(Some(PATIENCE)).unwrap();
    replica.write_all(b"PSYNC ? -1\r\n").unwrap();
    replica.read_exact(&mut [0; 11]).unwrap();
    for _ in 0..12 {
        set(&mut client, b"key", &vec![b'x'; 1024 * 1024]);
    }
    run(&mut client, "SET key value", OK);
    assert!(read_memory(&mut client) > before + MANY);
    drop(replica);
    let start = Instant::now();
    while read_memory(&mut client) > before + MANY {
        assert!(start.elapsed() < PATIENCE, "the list is still there");
        sleep(PAUSE);
    }
    assert_eq!(
        read_field(&mut client, "replication", "connected_slaves"),
        "0"
    );
}
