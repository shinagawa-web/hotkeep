use std::thread::sleep;
use std::time::{Duration, Instant};
use support::start_server_with;
use support::{Connection, MISSING, OK, bulk, free_port, launch_server, request, run};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const DEFAULT: &str = "user default on nopass ~* &* +@all";
const NO_KEY: &[u8] = b"-NOPERM No permissions to access a key\r\n";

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

fn list(connection: &mut Connection, line: &str) -> Vec<String> {
    let reply = ask(connection, line);
    reply.lines().skip(2).step_by(2).map(Into::into).collect()
}

fn expect_no_start(arguments: &[&str], error: &str) {
    let server = launch_server(free_port().unwrap(), arguments, &[]);
    let deadline = Instant::now() + LIMIT;
    while server.ended().is_none() {
        assert!(Instant::now() < deadline, "{arguments:?} starts a server");
        sleep(PAUSE);
    }
    let log = server.log();
    let log = String::from_utf8_lossy(&log);
    assert!(log.contains(error), "{log}");
}

#[test]
fn users_and_roles_are_given_at_the_start() {
    let arguments = [
        "--role",
        "reader",
        "~a*",
        "+get",
        "--user",
        "alice",
        "on",
        "nopass",
        "role=reader",
        "--user",
        "bob",
        "on",
        ">secret",
        "(~b*",
        "+set)",
    ];
    let server = start_server_with(&arguments, &[]);
    let mut connection = server.connect("default: ");
    let users = list(&mut connection, "ACL LIST");
    assert_eq!(users.len(), 4, "{users:?}");
    assert!(users.iter().any(|user| user == DEFAULT), "{users:?}");
    let names = ask(&mut connection, "ACL USERS");
    for name in ["alice", "bob", "default"] {
        assert!(names.contains(name), "{names}");
    }
    let mut alice = server.connect("alice: ");
    run(&mut alice, "AUTH alice any", OK);
    run(&mut alice, "GET a1", MISSING);
    run(&mut alice, "GET b1", NO_KEY);
    let mut bob = server.connect("bob: ");
    run(&mut bob, "AUTH bob secret", OK);
    run(&mut bob, "SET b1 1", OK);
}

#[test]
fn the_default_user_is_given_at_the_start() {
    let arguments = [
        "--user", "default", "on", "nopass", "~*", "+@all", "-flushdb",
    ];
    let server = start_server_with(&arguments, &[]);
    let mut connection = server.connect("");
    let error = b"-NOPERM User default has no permissions to run the 'flushdb' command\r\n";
    run(&mut connection, "FLUSHDB", error);
    let error = b"-NOPERM No permissions to access a channel\r\n";
    run(&mut connection, "SUBSCRIBE news", error);
    run(&mut connection, "SET key 1", OK);
}

#[test]
fn new_users_start_with_the_chosen_channels() {
    for (choice, is_open) in [("allchannels", true), ("resetchannels", false)] {
        let server = start_server_with(&["--acl-pubsub-default", choice], &[]);
        let mut connection = server.connect("");
        let shown = ask(&mut connection, "CONFIG GET acl-pubsub-default");
        assert!(shown.contains(choice), "{shown}");
        run(&mut connection, "ACL SETUSER alice on nopass +@all", OK);
        let reply = ask(&mut connection, "ACL DRYRUN alice PUBLISH news 1");
        assert_eq!(reply == "+OK\r\n", is_open, "{reply}");
    }
}

#[test]
fn users_given_twice_or_wrong_prevent_the_start() {
    let twice = "Duplicate user";
    expect_no_start(&["--user", "foo", "--user", "foo"], twice);
    expect_no_start(&["--user", "default", "--user", "default"], twice);
    expect_no_start(&["--user", "foo", "+nothing"], "nothing");
}

#[test]
fn users_come_from_one_place_only() {
    let arguments = ["--user", "foo", "on", "--aclfile", "/dev/null"];
    expect_no_start(&arguments, "not both");
}
