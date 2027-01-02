use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(50);

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim().to_string()
}

fn read_info(connection: &mut Connection) -> String {
    connection.send(&request(&[b"INFO", b"replication"]));
    let length = read_line(connection)[1..].parse::<usize>().unwrap();
    let info = connection.receive_exactly(length + 2);
    String::from_utf8(info).unwrap()
}

#[test]
fn a_replica_is_good_once_it_has_the_copy_and_answers() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "CONFIG SET min-replicas-to-write 1", OK);
    let error = b"-NOREPLICAS Not enough good replicas to write.\r\n";
    run(&mut connection, "SET key 1", error);
    assert!(read_info(&mut connection).contains("min_slaves_good_slaves:0"));
    let mut replica = server.connect("replica: ");
    replica.send(b"PSYNC ? -1\r\n");
    while !read_line(&mut replica).starts_with("+FULLRESYNC ") {}
    let mut line = String::new();
    while line.is_empty() {
        line = read_line(&mut replica);
    }
    replica.receive_exactly(line[1..].parse().unwrap());
    let deadline = Instant::now() + LIMIT;
    loop {
        replica.send(&request(&[b"REPLCONF", b"ACK", b"0"]));
        let info = read_info(&mut connection);
        if info.contains("min_slaves_good_slaves:1") {
            break;
        }
        assert!(Instant::now() < deadline, "{info}");
        sleep(PAUSE);
    }
    run(&mut connection, "SET key 1", OK);
}
