use std::time::Duration;
use support::{Connection, OK, OwnServer, array, bulk, request, run, start_cluster};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const VALUE: &[u8] = b"$5\r\nvalue\r\n";
const PONG: &[u8] = b"+PONG\r\n";

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&[request(&words), request(&[b"PING"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(PONG) {
        reply.extend(connection.receive_exactly(1));
    }
    String::from_utf8(reply).unwrap()
}

fn find_id(connection: &mut Connection) -> String {
    let reply = ask(connection, "CLUSTER MYID");
    reply.lines().nth(1).unwrap().into()
}

/// A client that keeps the value of a key in slot 5061 and of one in another slot.
fn start_keeper(server: &OwnServer) -> Connection {
    let mut keeper = server.connect("keeper: ");
    ask(&mut keeper, "HELLO 3");
    run(&mut keeper, "CLIENT TRACKING ON", OK);
    for key in ["bar", "{b}stays"] {
        run(&mut keeper, &format!("SET {key} value"), OK);
        run(&mut keeper, &format!("GET {key}"), VALUE);
    }
    keeper
}

fn expect_told(keeper: &mut Connection) {
    let told = [b">2\r\n".to_vec(), bulk(b"invalidate"), array(&["bar"])].concat();
    keeper.expect_reply_within(&told, LONGEST_WAIT);
    run(keeper, "GET {b}stays", VALUE);
}

#[test]
fn keys_of_an_emptied_slot() {
    let server = start_cluster(1).remove(0);
    let mut other = server.connect("other: ");
    let mut keeper = start_keeper(&server);
    run(&mut other, "CLUSTER FLUSHSLOT 5061", OK);
    expect_told(&mut keeper);
}

#[test]
fn keys_of_a_slot_that_is_moved() {
    let servers = start_cluster(2);
    let [mut first, mut second] = [0, 1].map(|number| servers[number].connect("server: "));
    let mut keeper = start_keeper(&servers[0]);
    let id = find_id(&mut second);
    let line = format!("CLUSTER MIGRATESLOTS SLOTSRANGE 5061 5061 NODE {id}");
    run(&mut first, &line, OK);
    expect_told(&mut keeper);
}

#[test]
fn keys_of_a_slot_that_another_server_takes() {
    let servers = start_cluster(2);
    let [mut first, mut second] = [0, 1].map(|number| servers[number].connect("server: "));
    let mut keeper = start_keeper(&servers[0]);
    let [old, new] = [&mut first, &mut second].map(find_id);
    for action in [format!("IMPORTING {old}"), format!("NODE {new}")] {
        run(&mut second, &format!("CLUSTER SETSLOT 5061 {action}"), OK);
    }
    expect_told(&mut keeper);
}
