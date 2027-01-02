use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};
use std::{env, fs, process};
use support::{Connection, OK, OwnServer, free_port, launch_server, request, run};
use support::{start_server, start_server_with};

const PONG: &[u8] = b"+PONG\r\n";
const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const DEFAULT: &str = "user default on nopass ~* &* +@all";
const UNCHANGED: &str = "WARNING: ACL errors detected, no change to the previously active ACL \
    rules was performed";

/// A file of users, which is removed in the end.
struct Users(PathBuf);

impl Users {
    fn new(name: &str, text: &str) -> Users {
        let path = env::temp_dir().join(format!("acl-{name}-{}", process::id()));
        fs::write(&path, text).unwrap();
        Users(path)
    }

    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }

    fn write(&self, text: &str) {
        fs::write(&self.0, text).unwrap();
    }

    fn start(&self) -> (OwnServer, Connection) {
        let server = start_server_with(&["--aclfile", self.path()], &[]);
        let connection = server.connect("default: ");
        (server, connection)
    }
}

impl Drop for Users {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn split(line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    request(&words)
}

fn ask(connection: &mut Connection, lines: &[&str]) -> String {
    let requests = lines.iter().chain(&["PING"]).map(|line| split(line));
    connection.send(&requests.collect::<Vec<_>>().concat());
    let mut received = Vec::new();
    while !received.ends_with(PONG) {
        received.extend(connection.receive_exactly(1));
    }
    received.truncate(received.len() - PONG.len());
    String::from_utf8(received).unwrap()
}

fn list(connection: &mut Connection) -> Vec<String> {
    let listed = ask(connection, &["ACL LIST"]);
    let lines = listed.split("\r\n").skip(1);
    let lines = lines.filter(|line| !line.starts_with('$') && !line.is_empty());
    lines.map(String::from).collect()
}

fn expect_closed(connection: &mut Connection) {
    let (received, is_closed) = connection.receive_for(LIMIT);
    assert!(received.is_empty() && is_closed, "{received:?}");
}

#[test]
fn users_of_the_file_can_log_in() {
    let text = "\n  user alice on >secret ~a* +get role=writer \r\nrole writer ~w* +set\n\n\
        user bob on nopass (~b* +get) -@all\n";
    let users = Users::new("start", text);
    let (server, mut connection) = users.start();
    let hash = "2bb80d537b1da3e38bd30361aa855686bde0eacd7162fef6a25fe97bf527a25b";
    let expected = [
        "role writer ~w* resetchannels -@all +set",
        &format!("user alice on #{hash} ~a* resetchannels -@all +get role=writer"),
        "user bob on nopass resetchannels -@all (~b* resetchannels -@all +get)",
        DEFAULT,
    ];
    assert_eq!(list(&mut connection), expected);
    let mut alice = server.connect("alice: ");
    run(&mut alice, "AUTH alice secret", OK);
    run(&mut alice, "SET w1 1", OK);
}

#[test]
fn the_default_user_of_the_file_is_used() {
    let users = Users::new("default", "user default on >secret ~* &* +@all\n");
    let (server, mut connection) = users.start();
    let error = b"-NOAUTH Authentication required.\r\n";
    run(&mut connection, "GET key", error);
    run(&mut connection, "AUTH secret", OK);
    users.write("user default on nopass ~* &* +@all -flushall\n");
    run(&mut connection, "ACL LOAD", OK);
    let mut other = server.connect("other: ");
    run(&mut other, "SET key 1", OK);
    let error = b"-NOPERM User default has no permissions to run the 'flushall' command\r\n";
    run(&mut other, "FLUSHALL", error);
    run(&mut connection, "FLUSHALL", error);
    users.write("");
    run(&mut connection, "ACL LOAD", OK);
    assert_eq!(list(&mut connection), [DEFAULT]);
}

#[test]
fn saved_users_are_there_again() {
    let users = Users::new("save", "");
    let (server, mut connection) = users.start();
    for line in [
        "ACL SETROLE reader ~a* +get",
        "ACL SETUSER alice on >secret %R~b* &news db=1 +@all -set role=reader",
        "ACL SETUSER bob off (~c +get)",
        "ACL SAVE",
    ] {
        run(&mut connection, line, OK);
    }
    let listed = list(&mut connection);
    let saved = fs::read_to_string(&users.0).unwrap();
    assert_eq!(saved, listed.join("\n") + "\n");
    drop(server);
    let (_server, mut connection) = users.start();
    assert_eq!(list(&mut connection), listed);
    run(&mut connection, "ACL SETUSER alice reset", OK);
    run(&mut connection, "ACL SETROLE other", OK);
    run(&mut connection, "ACL LOAD", OK);
    assert_eq!(list(&mut connection), listed);
}

#[test]
fn connections_follow_the_loaded_users() {
    let text = "user alice on nopass ~* &* +@all\nuser bob on nopass &* +@all\n";
    let users = Users::new("load", text);
    let (server, mut connection) = users.start();
    let mut log_in = |name: &str, line: &str| {
        let mut user = server.connect("user: ");
        run(&mut user, &format!("AUTH {name} anything"), OK);
        ask(&mut user, &["PING"]);
        user.send(&split(line));
        user
    };
    let mut alice = log_in("alice", "PING");
    alice.expect_reply(PONG);
    let mut listener = log_in("alice", "SUBSCRIBE news");
    listener.expect_reply(b"*3\r\n$9\r\nsubscribe\r\n$4\r\nnews\r\n:1\r\n");
    let mut kept = log_in("alice", "SUBSCRIBE other");
    kept.expect_reply(b"*3\r\n$9\r\nsubscribe\r\n$5\r\nother\r\n:1\r\n");
    let mut bob = log_in("bob", "PING");
    bob.expect_reply(PONG);
    users.write("user alice on nopass ~a* &other +@all\n");
    run(&mut connection, "ACL LOAD", OK);
    expect_closed(&mut bob);
    expect_closed(&mut listener);
    run(&mut connection, "PUBLISH other 1", b":1\r\n");
    kept.expect_reply(b"*3\r\n$7\r\nmessage\r\n$5\r\nother\r\n$1\r\n1\r\n");
    run(&mut alice, "SET a1 1", OK);
    run(
        &mut alice,
        "SET b1 1",
        b"-NOPERM No permissions to access a key\r\n",
    );
}

#[test]
fn a_wrong_file_changes_nothing() {
    let users = Users::new("wrong", "user alice on nopass +get\n");
    let (_server, mut connection) = users.start();
    let before = list(&mut connection);
    let path = users.path();
    for (text, error) in [
        (
            "user",
            format!("{path}:1 should start with user keyword followed by the username. "),
        ),
        (
            "users bob",
            format!("{path}:1 should start with user or role keyword. "),
        ),
        (
            "\nrole",
            format!("{path}:2: role line requires a role name. "),
        ),
        (
            "role a,b",
            format!("{path}:1: invalid role name 'a,b': Role names can't contain commas. "),
        ),
        (
            "role a\nrole a",
            "WARNING: Duplicate role 'a' found on line 2. ".into(),
        ),
        (
            "user a\nuser a",
            "WARNING: Duplicate user 'a' found on line 2. ".into(),
        ),
        (
            "role a on",
            format!("{path}:1: Error in ACL SETROLE modifier 'on': Syntax error. "),
        ),
        (
            "user a +nothing -none",
            format!(
                "{path}:1: Error in applying operation '+nothing': Unknown command or category \
                 name in ACL. {path}:1: Error in applying operation '-none': Unknown command or \
                 category name in ACL. "
            ),
        ),
        ("user a wrong db=a", format!("{path}:1: Syntax error. ")),
        (
            "user a role=b\nuser b nothing",
            format!("{path}:1: The specified ACL role does not exist. {path}:2: Syntax error. "),
        ),
        (
            "user a\tb on",
            format!("'{path}:1: username 'a\tb' contains invalid characters. "),
        ),
        (
            "user a (+get",
            format!("{path}:1: Unmatched parenthesis in selector definition."),
        ),
    ] {
        users.write(text);
        let error = format!("-ERR {error}{UNCHANGED}\r\n");
        run(&mut connection, "ACL LOAD", error.as_bytes());
        assert_eq!(list(&mut connection), before);
    }
}

#[test]
fn a_missing_file_is_an_error() {
    let users = Users::new("missing", "user alice on nopass +get\n");
    let (_server, mut connection) = users.start();
    fs::remove_file(&users.0).unwrap();
    let reason = "No such file or directory";
    let error = format!(
        "-ERR Error loading ACLs, opening file '{}': {reason}\r\n",
        users.path()
    );
    run(&mut connection, "ACL LOAD", error.as_bytes());
    run(&mut connection, "ACL SAVE", OK);
    assert!(
        fs::read_to_string(&users.0)
            .unwrap()
            .starts_with("user alice on nopass ")
    );
}

#[test]
fn a_file_that_cannot_be_written() {
    let users = Users::new("folder", "");
    let (_server, mut connection) = users.start();
    fs::remove_file(&users.0).unwrap();
    fs::create_dir(&users.0).unwrap();
    let error = b"-ERR There was an error trying to save the ACLs. Please check the server logs \
        for more information\r\n";
    run(&mut connection, "ACL SAVE", error);
    fs::remove_dir(&users.0).unwrap();
}

#[test]
fn without_a_file_users_are_not_saved() {
    let server = start_server();
    let mut connection = server.connect("");
    let error = b"-ERR This instance is not configured to use an ACL file. You may want to \
        specify users via the ACL SETUSER command and then issue a CONFIG REWRITE (assuming you \
        have a configuration file set) in order to store users in the configuration.\r\n";
    for line in ["ACL LOAD", "ACL SAVE"] {
        run(&mut connection, line, error);
    }
    run(
        &mut connection,
        "CONFIG GET aclfile",
        b"*2\r\n$7\r\naclfile\r\n$0\r\n\r\n",
    );
    let error = b"-ERR CONFIG SET failed (possibly related to argument 'aclfile') - can't set \
        immutable config\r\n";
    run(&mut connection, "CONFIG SET aclfile users", error);
}

#[test]
fn a_server_with_a_wrong_file_does_not_start() {
    for (name, text) in [("first", Some("user alice nothing\n")), ("second", None)] {
        let users = Users::new(name, text.unwrap_or_default());
        if text.is_none() {
            fs::remove_file(&users.0).unwrap();
        }
        let port = free_port().unwrap();
        let server = launch_server(port, &["--aclfile", users.path()], &[]);
        let deadline = Instant::now() + LIMIT;
        let status = loop {
            if let Some(status) = server.ended() {
                break status;
            }
            assert!(Instant::now() < deadline, "the server runs");
            sleep(PAUSE);
        };
        assert!(!status.success(), "{status}");
    }
}
