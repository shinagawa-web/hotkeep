use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, OwnServer, request, run, start_server_with};

fn start() -> (OwnServer, Connection) {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let connection = server.connect("");
    (server, connection)
}

fn last_use(connection: &mut Connection) -> u64 {
    connection.send(&request(&[b"DEBUG", b"OBJECT", b"key"]));
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let line = String::from_utf8(line).unwrap();
    let mut words = line.split_whitespace();
    let word = words.find_map(|word| word.strip_prefix("lru:"));
    word.expect("the field lru").parse().unwrap()
}

#[test]
fn a_read_changes_it_unless_the_client_leaves_it() {
    let (_server, mut connection) = start();
    run(&mut connection, "SET key 1", OK);
    run(&mut connection, "CLIENT NO-TOUCH ON", OK);
    let first = last_use(&mut connection);
    sleep(Duration::from_millis(1100));
    run(&mut connection, "GET key", b"$1\r\n1\r\n");
    assert_eq!(last_use(&mut connection), first);
    run(&mut connection, "CLIENT NO-TOUCH OFF", OK);
    run(&mut connection, "GET key", b"$1\r\n1\r\n");
    assert!(last_use(&mut connection) > first);
}
