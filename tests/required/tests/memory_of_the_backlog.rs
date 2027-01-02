use support::{Connection, request, start_server};

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim().to_string()
}

fn read_backlog(connection: &mut Connection) -> usize {
    connection.send(&request(&[b"MEMORY", b"STATS"]));
    while read_line(connection) != "replication.backlog" {}
    let size = read_line(connection);
    connection.send(&request(&[b"ECHO", b"the end"]));
    while read_line(connection) != "the end" {}
    size.strip_prefix(':').unwrap().parse().unwrap()
}

#[test]
fn the_changes_kept_for_replicas_are_counted() {
    let server = start_server();
    let mut connection = server.connect("");
    assert_eq!(read_backlog(&mut connection), 0);
    let mut replica = server.connect("replica: ");
    replica.send(b"PSYNC ? -1\r\n");
    while !read_line(&mut replica).starts_with("+FULLRESYNC ") {}
    let size = read_backlog(&mut connection);
    assert!(size > 0, "{size}");
}
