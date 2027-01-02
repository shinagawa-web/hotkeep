use support::{Connection, OK, bulk, request, run, start_server_with};

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let end = b"the end of the reply";
    let echo = bulk(end);
    connection.send(&[request(&words), request(&[b"ECHO", end])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(&echo) {
        reply.extend(connection.receive_exactly(1));
    }
    reply.truncate(reply.len() - echo.len());
    String::from_utf8(reply).unwrap()
}

#[test]
fn a_protected_client_stays_in_the_list_when_it_is_disconnected() {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let mut connection = server.connect("");
    let mut other = server.connect("other: ");
    let id = ask(&mut other, "CLIENT ID");
    let id = id.trim().trim_start_matches(':');
    run(&mut connection, &format!("DEBUG PROTECT-CLIENT {id}"), OK);
    run(&mut connection, &format!("CLIENT KILL ID {id}"), b":1\r\n");
    let list = ask(&mut connection, "CLIENT LIST");
    assert!(list.contains(&format!("id={id} ")), "{list}");
}

#[test]
fn only_connected_clients_are_protected() {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let mut connection = server.connect("");
    let error = b"-ERR Invalid client id\r\n";
    run(&mut connection, "DEBUG PROTECT-CLIENT one", error);
    let error = b"-ERR No such client\r\n";
    run(&mut connection, "DEBUG PROTECT-CLIENT 1000000", error);
}
