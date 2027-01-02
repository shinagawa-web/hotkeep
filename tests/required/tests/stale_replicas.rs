use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, array, bulk, request, run, start_server, start_server_with,
};

const SETTING: &str = "replica-serve-stale-data";
const STALE: &str = "MASTERDOWN Link with MASTER is down and replica-serve-stale-data \
    is set to 'no'.\r\n";
const READ_ONLY: &[u8] = b"-READONLY You can't write against a read only replica.\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ONE: &[u8] = b":1\r\n";
const BOTH: &str = "#!lua flags=allow-stale,no-writes\nreturn ";

fn stale() -> Vec<u8> {
    format!("-{STALE}").into_bytes()
}

fn choose(connection: &mut Connection, value: &str) {
    run(connection, &format!("CONFIG SET {SETTING} {value}"), OK);
}

fn become_stale(connection: &mut Connection) {
    choose(connection, "no");
    run(connection, "REPLICAOF 127.0.0.1 1", OK);
}

fn run_script(connection: &mut Connection, text: &str, reply: &[u8]) {
    connection.send(&request(&[b"EVAL", text.as_bytes(), b"1", b"key"]));
    connection.expect_reply(reply);
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap()
}

#[test]
fn a_replica_without_its_primary_refuses_to_read() {
    let server = start_server();
    let mut connection = server.connect("first: ");
    run(&mut connection, "SET key 1", OK);
    run(&mut connection, "REPLICAOF 127.0.0.1 1", OK);
    run(&mut connection, "GET key", &bulk(b"1"));
    choose(&mut connection, "no");
    for line in [
        "GET key",
        "PING",
        "DBSIZE",
        "OBJECT ENCODING key",
        "MEMORY USAGE key",
        "FUNCTION LIST",
        "WAIT 0 0",
    ] {
        run(&mut connection, line, &stale());
    }
    run(&mut connection, "SET key 2", READ_ONLY);
    run(&mut connection, "SELECT 0", OK);
    run(&mut connection, "WATCH key", OK);
    run(&mut connection, "PUBLISH channel text", b":0\r\n");
    run(&mut connection, "ECHO text", &bulk(b"text"));
    choose(&mut connection, "yes");
    run(&mut connection, "GET key", &bulk(b"1"));
    choose(&mut connection, "no");
    run(&mut connection, "REPLICAOF NO ONE", OK);
    run(&mut connection, "GET key", &bulk(b"1"));
    run(&mut connection, "SET key 2", OK);
}

#[test]
fn a_replica_that_is_connected_reads() {
    let [primary, replica] = [start_server(), start_server()];
    let [mut writer, mut reader] = [primary.connect("writer: "), replica.connect("reader: ")];
    choose(&mut writer, "no");
    choose(&mut reader, "no");
    run(&mut writer, "SET key 1", OK);
    let line = format!("REPLICAOF 127.0.0.1 {}", primary.port());
    run(&mut reader, &line, OK);
    writer.send(&request(&[b"WAIT", b"1", b"0"]));
    writer.expect_reply_within(ONE, Duration::from_secs(20));
    run(&mut reader, "GET key", &bulk(b"1"));
    run(&mut writer, "SET key 2", OK);
    run(&mut writer, "WAIT 1 0", ONE);
    run(&mut reader, "GET key", &bulk(b"2"));
    primary.kill();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        reader.send(&request(&[b"GET", b"key"]));
        let line = read_line(&mut reader);
        if line.as_bytes() == stale() {
            return;
        }
        assert_eq!(line, "$1\r\n");
        reader.expect_reply(b"2\r\n");
        assert!(Instant::now() < deadline, "the replica still reads");
    }
}

#[test]
fn transactions_are_refused_as_a_whole() {
    let server = start_server();
    let [mut first, mut second] = ["first: ", "second: "].map(|name| server.connect(name));
    let refused = format!("-EXECABORT Transaction discarded because of: {STALE}");
    run(&mut first, "SET key 1", OK);
    for line in ["GET key", "PING"] {
        run(&mut first, "MULTI", OK);
        run(&mut first, line, QUEUED);
        become_stale(&mut second);
        run(&mut first, "EXEC", refused.as_bytes());
        run(&mut first, "MULTI", OK);
        run(&mut first, line, &stale());
        let error = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
        run(&mut first, "EXEC", error);
        run(&mut second, "REPLICAOF NO ONE", OK);
    }
    become_stale(&mut second);
    run(&mut first, "MULTI", OK);
    run(&mut first, "ECHO text", QUEUED);
    run(&mut first, "EXEC", b"*1\r\n$4\r\ntext\r\n");
    run(&mut first, "MULTI", OK);
    run(&mut second, "REPLICAOF NO ONE", OK);
    run(&mut first, "GET key", QUEUED);
    run(&mut first, "EXEC", b"*1\r\n$1\r\n1\r\n");
}

#[test]
fn scripts_need_a_flag() {
    let server = start_server();
    let mut connection = server.connect("first: ");
    run_script(&mut connection, &format!("{BOTH}1"), ONE);
    run_script(
        &mut connection,
        &format!("{BOTH}redis.call('GET', KEYS[1])"),
        MISSING,
    );
    become_stale(&mut connection);
    for text in ["return 1", "#!lua flags=no-writes\nreturn 1"] {
        run_script(&mut connection, text, &stale());
    }
    run_script(
        &mut connection,
        "#!lua flags=allow-stale\nreturn 1",
        READ_ONLY,
    );
    run_script(&mut connection, &format!("{BOTH}1"), ONE);
    let text = format!("{BOTH}redis.call('ECHO', 'text')");
    run_script(&mut connection, &text, &bulk(b"text"));
    let text = format!("{BOTH}redis.pcall('GET', KEYS[1]).err");
    let error = b"ERR Can not execute the command on a stale replica";
    run_script(&mut connection, &text, &bulk(error));
}

#[test]
fn functions_need_a_flag() {
    let server = start_server();
    let mut connection = server.connect("first: ");
    let text = "#!lua name=numbers\n\
        local function one() return 1 end\n\
        server.register_function{function_name='plain', callback=one, flags={'no-writes'}}\n\
        server.register_function{function_name='any', callback=one, \
        flags={'no-writes', 'allow-stale'}}";
    connection.send(&request(&[b"FUNCTION", b"LOAD", text.as_bytes()]));
    connection.expect_reply(&bulk(b"numbers"));
    run(&mut connection, "FCALL plain 0", ONE);
    become_stale(&mut connection);
    run(&mut connection, "FCALL plain 0", &stale());
    run(&mut connection, "FCALL any 0", ONE);
}

#[test]
fn the_setting_has_two_names() {
    let server = start_server_with(&["--replica-serve-stale-data", "no"], &[]);
    let mut connection = server.connect("first: ");
    for (name, value) in [(SETTING, "yes"), ("slave-serve-stale-data", "no")] {
        let line = format!("CONFIG GET {name}");
        run(&mut connection, &format!("CONFIG SET {name} {value}"), OK);
        run(&mut connection, &line, &array(&[name, value]));
    }
    let error = format!(
        "-ERR CONFIG SET failed (possibly related to argument '{SETTING}') - \
         argument must be 'yes' or 'no'\r\n"
    );
    run(
        &mut connection,
        &format!("CONFIG SET {SETTING} maybe"),
        error.as_bytes(),
    );
    run(&mut connection, "REPLICAOF 127.0.0.1 1", OK);
    run(&mut connection, "GET key", &stale());
}
