use std::fs;
use support::{Connection, OK, bulk, get, request, run, set, start_server};

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn remove_directory(connection: &mut Connection) {
    connection.send(&request(&[b"CONFIG", b"GET", b"dir"]));
    let lines = [(); 5].map(|()| receive_line(connection));
    fs::remove_dir_all(&lines[4]).unwrap();
}

fn is_refused(connection: &mut Connection, words: &[&[u8]]) {
    connection.send(&request(words));
    let reply = receive_line(connection);
    assert!(reply.starts_with("-ERR"), "{reply}");
}

#[test]
fn a_server_that_cannot_save_does_not_shut_down() {
    let server = start_server();
    let mut connection = server.connect("");
    set(&mut connection, b"key", b"value");
    remove_directory(&mut connection);
    is_refused(&mut connection, &[b"SAVE"]);
    is_refused(&mut connection, &[b"SHUTDOWN", b"SAVE"]);
    get(&mut connection, b"key", &bulk(b"value"));
    run(&mut connection, "SET key other", OK);
    assert!(server.ended().is_none());
}
