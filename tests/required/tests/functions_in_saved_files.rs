use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, exchange, get, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(5);
const PAUSE: Duration = Duration::from_millis(5);
const NOT_FOUND: &[u8] = b"-ERR Function not found\r\n";
const HASH: &str = "e0e1f9fabfc9d4800c877a703b823ac0578ff8db";

fn load(connection: &mut Connection, name: &str, number: usize) {
    let text = format!(
        "#!lua name={name}\nserver.register_function{{function_name='{name}', \
        callback=function() return {number} end, description='gives {number}', flags={{'no-writes'}}}}"
    );
    let line = request(&[b"FUNCTION", b"LOAD", b"REPLACE", text.as_bytes()]);
    exchange(connection, &line, &bulk(name.as_bytes()));
}

fn receive_bulk(connection: &mut Connection) -> Vec<u8> {
    let mut size = Vec::new();
    while !size.ends_with(b"\r\n") {
        size.extend(connection.receive_exactly(1));
    }
    let size = String::from_utf8(size).unwrap();
    let size: usize = size.trim_end().trim_start_matches('$').parse().unwrap();
    let mut text = connection.receive_exactly(size + 2);
    text.truncate(size);
    text
}

fn is_loading(connection: &mut Connection) -> bool {
    connection.send(&request(&[b"INFO", b"persistence"]));
    let text = String::from_utf8(receive_bulk(connection)).unwrap();
    !text.lines().any(|line| line == "loading:0")
}

fn start_after_kill(server: &OwnServer) -> Connection {
    server.start_again();
    let mut connection = server.connect("started again: ");
    let deadline = Instant::now() + PATIENCE;
    while is_loading(&mut connection) {
        assert!(Instant::now() < deadline, "the file is not loaded");
        sleep(PAUSE);
    }
    connection
}

fn expect_listed(connection: &mut Connection, name: &str, number: usize) {
    let details = [
        &b"*1\r\n*6\r\n"[..],
        &bulk(b"library_name"),
        &bulk(name.as_bytes()),
        &bulk(b"engine"),
        &bulk(b"LUA"),
        &bulk(b"functions"),
        b"*1\r\n*6\r\n",
        &bulk(b"name"),
        &bulk(name.as_bytes()),
        &bulk(b"description"),
        &bulk(format!("gives {number}").as_bytes()),
        &bulk(b"flags"),
        b"*1\r\n+no-writes\r\n",
    ];
    let line = format!("FUNCTION LIST LIBRARYNAME {name}");
    run(connection, &line, &details.concat());
}

fn expect_count(connection: &mut Connection, count: usize) {
    let reply = format!(
        "*4\r\n$14\r\nrunning_script\r\n$-1\r\n$7\r\nengines\r\n*2\r\n$3\r\nLUA\r\n*4\r\n\
        $15\r\nlibraries_count\r\n:{count}\r\n$15\r\nfunctions_count\r\n:{count}\r\n"
    );
    run(connection, "FUNCTION STATS", reply.as_bytes());
}

#[test]
fn saved_functions_are_there_again() {
    let server = start_server();
    let mut connection = server.connect("");
    load(&mut connection, "seven", 7);
    load(&mut connection, "eight", 8);
    run(&mut connection, "SET key value", OK);
    run(&mut connection, "SAVE", OK);
    let mut connection = start_after_kill(&server);
    expect_count(&mut connection, 2);
    expect_listed(&mut connection, "seven", 7);
    expect_listed(&mut connection, "eight", 8);
    run(&mut connection, "FCALL_RO seven 0", b":7\r\n");
    run(&mut connection, "FCALL eight 0", b":8\r\n");
    get(&mut connection, b"key", &bulk(b"value"));
}

#[test]
fn functions_without_any_key_are_saved() {
    let server = start_server();
    load(&mut server.connect(""), "seven", 7);
    run(&mut server.connect(""), "SAVE", OK);
    let mut connection = start_after_kill(&server);
    run(&mut connection, "DBSIZE", b":0\r\n");
    run(&mut connection, "FCALL seven 0", b":7\r\n");
}

#[test]
fn changes_after_the_save_are_lost() {
    let server = start_server();
    let mut connection = server.connect("");
    load(&mut connection, "replaced", 1);
    load(&mut connection, "deleted", 2);
    run(&mut connection, "SAVE", OK);
    load(&mut connection, "replaced", 3);
    load(&mut connection, "added", 4);
    run(&mut connection, "FUNCTION DELETE deleted", OK);
    let mut connection = start_after_kill(&server);
    run(&mut connection, "FCALL replaced 0", b":1\r\n");
    run(&mut connection, "FCALL deleted 0", b":2\r\n");
    run(&mut connection, "FCALL added 0", NOT_FOUND);
    expect_count(&mut connection, 2);
}

#[test]
fn loaded_scripts_are_not_saved() {
    let server = start_server();
    let mut connection = server.connect("");
    let line = request(&[b"SCRIPT", b"LOAD", b"return 1"]);
    exchange(&mut connection, &line, &bulk(HASH.as_bytes()));
    run(&mut connection, "SAVE", OK);
    let exists = format!("SCRIPT EXISTS {HASH}");
    run(&mut connection, &exists, b"*1\r\n:1\r\n");
    let mut connection = start_after_kill(&server);
    run(&mut connection, &exists, b"*1\r\n:0\r\n");
}
