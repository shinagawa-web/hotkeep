use std::thread::sleep;
use std::time::{Duration, Instant};
use support::start_server_with;
use support::{Connection, MISSING, OK, bulk, free_port, launch_server, request, run};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);

fn ask(connection: &mut Connection, words: &[&str]) -> String {
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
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

fn expect_unknown(connection: &mut Connection, words: &[&str]) {
    let reply = ask(connection, words);
    let error = format!("-ERR unknown command '{}', with args", words[0]);
    assert!(reply.starts_with(&error), "{reply}");
}

#[test]
fn commands_are_known_under_their_new_names_only() {
    let arguments = [
        "--rename-command",
        "INCR",
        "VINCR",
        "--rename-command",
        "PING",
        "between",
        "--rename-command",
        "Between",
        "vping",
        "--rename-command",
        "FLUSHALL",
        "",
    ];
    let server = start_server_with(&arguments, &[]);
    let mut connection = server.connect("");
    run(&mut connection, "vincr count", b":1\r\n");
    run(&mut connection, "VINCR count", b":2\r\n");
    expect_unknown(&mut connection, &["INCR", "count"]);
    run(&mut connection, "VPING", b"+PONG\r\n");
    expect_unknown(&mut connection, &["PING"]);
    expect_unknown(&mut connection, &["between"]);
    expect_unknown(&mut connection, &["flushall"]);
    run(&mut connection, "GET count", &bulk(b"2"));
}

#[test]
fn a_free_name_is_taken_by_another_command() {
    let arguments = [
        "--rename-command",
        "GET",
        "old-get",
        "--rename-command",
        "STRLEN",
        "GET",
    ];
    let server = start_server_with(&arguments, &[]);
    let mut connection = server.connect("");
    run(&mut connection, "SET key value", OK);
    run(&mut connection, "GET key", b":5\r\n");
    run(&mut connection, "OLD-GET key", &bulk(b"value"));
    expect_unknown(&mut connection, &["STRLEN", "key"]);
}

#[test]
fn transactions_and_scripts_use_the_new_names() {
    let arguments = ["--rename-command", "INCR", "VINCR"];
    let server = start_server_with(&arguments, &[]);
    let mut connection = server.connect("");
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "VINCR count", b"+QUEUED\r\n");
    run(&mut connection, "EXEC", b"*1\r\n:1\r\n");
    let script = "return redis.call('vincr', KEYS[1]) + redis.call('VINCR', KEYS[1])";
    let reply = ask(&mut connection, &["EVAL", script, "1", "count"]);
    assert_eq!(reply, ":5\r\n");
    let script = "return redis.call('incr', KEYS[1])";
    let reply = ask(&mut connection, &["EVAL", script, "1", "count"]);
    assert!(
        reply.contains("Unknown command called from script")
            || reply.contains("Unknown Redis command called from script"),
        "{reply}"
    );
    run(&mut connection, "GET count", &bulk(b"3"));
}

#[test]
fn rights_keep_the_first_names() {
    let arguments = ["--rename-command", "INCR", "VINCR"];
    let server = start_server_with(&arguments, &[]);
    let mut connection = server.connect("");
    run(
        &mut connection,
        "ACL SETUSER alice on nopass ~* +@all -incr",
        OK,
    );
    run(&mut connection, "AUTH alice any", OK);
    let error = b"-NOPERM User alice has no permissions to run the 'incr' command\r\n";
    run(&mut connection, "VINCR count", error);
    run(&mut connection, "GET count", MISSING);
}

#[test]
fn wrong_names_prevent_the_start() {
    for names in [["NOTHING", "other"], ["GET", "SET"]] {
        let arguments = ["--rename-command", names[0], names[1]];
        let server = launch_server(free_port().unwrap(), &arguments, &[]);
        let deadline = Instant::now() + LIMIT;
        while server.ended().is_none() {
            assert!(Instant::now() < deadline, "{names:?} starts a server");
            sleep(PAUSE);
        }
    }
}
