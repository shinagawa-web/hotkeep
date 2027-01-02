use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, MISSING, OK, OwnServer, request, run, start_server};

const PONG: &[u8] = b"+PONG\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const NO_KEY: &[u8] = b"-NOPERM No permissions to access a key\r\n";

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

/// A server, a connection that may do everything, and one of the user alice, who may also use PING.
fn start(rules: &str) -> (OwnServer, Connection, Connection) {
    let server = start_server();
    let mut connection = server.connect("default: ");
    let line = format!("ACL SETUSER alice on nopass {rules} +ping");
    run(&mut connection, &line, OK);
    let mut alice = server.connect("alice: ");
    run(&mut alice, "AUTH alice anything", OK);
    (server, connection, alice)
}

/// The reason, the context, the object and the user of the newest entry in ACL LOG.
fn newest(connection: &mut Connection) -> String {
    let log = ask(connection, &["ACL LOG 1"]);
    let lines: Vec<_> = log.split("\r\n").collect();
    let value = |name| {
        let place = lines.iter().position(|line| *line == name);
        lines[place.unwrap_or_else(|| panic!("no {name}: {log}")) + 2]
    };
    ["reason", "context", "object", "username"]
        .map(value)
        .join(" ")
}

#[test]
fn a_refused_exec_ends_the_transaction() {
    let (_server, mut connection, mut alice) = start("~a* +@all -exec");
    run(&mut alice, "MULTI", OK);
    run(&mut alice, "SET a1 1", QUEUED);
    let reason = "NOPERM User alice has no permissions to run the 'exec' command";
    let error = format!("-EXECABORT Transaction discarded because of: {reason}\r\n");
    run(&mut alice, "EXEC", error.as_bytes());
    assert_eq!(newest(&mut connection), "command multi exec alice");
    run(&mut alice, "GET a1", MISSING);
}

#[test]
fn the_keys_in_the_conditions_of_exec_are_checked() {
    let (_server, mut connection, mut alice) = start("~a* +@all");
    run(&mut alice, "MULTI", OK);
    run(&mut alice, "SET a1 1", QUEUED);
    let reason = "NOPERM No permissions to access a key";
    let error = format!("-EXECABORT Transaction discarded because of: {reason}\r\n");
    run(&mut alice, "EXEC NX d1", error.as_bytes());
    assert_eq!(newest(&mut connection), "key multi d1 alice");
    run(&mut alice, "MULTI", OK);
    run(&mut alice, "SET a1 1", QUEUED);
    run(&mut alice, "EXEC NX a1", b"*1\r\n+OK\r\n");
}

#[test]
fn a_database_lost_before_exec() {
    let (_server, mut connection, mut alice) = start("~* +@all");
    run(&mut alice, "MULTI", OK);
    run(&mut alice, "SET key 1", QUEUED);
    run(&mut connection, "ACL SETUSER alice db=1", OK);
    let error = "-NOPERM ACLs rules changed between the moment the transaction was accumulated \
        and the EXEC call. This command is no longer allowed for the following reason: no \
        permission\r\n";
    let reply = format!("*1\r\n{error}");
    run(&mut alice, "EXEC", reply.as_bytes());
    assert_eq!(newest(&mut connection), "database multi set alice");
}

#[test]
fn a_waiting_command_loses_its_right() {
    let (_server, mut connection, mut alice) = start("~a* +blpop +client|id");
    let id = ask(&mut alice, &["CLIENT ID"]);
    alice.send(&split("BLPOP a1 0"));
    let deadline = Instant::now() + LIMIT;
    let waits = format!("id={} ", id[1..].trim_end());
    loop {
        let listed = ask(&mut connection, &["CLIENT LIST"]);
        let line = listed.lines().find(|line| line.starts_with(&waits));
        if line.is_some_and(|line| line.contains(" flags=b ")) {
            break;
        }
        assert!(Instant::now() < deadline, "{listed}");
        sleep(PAUSE);
    }
    run(&mut connection, "ACL SETUSER alice resetkeys", OK);
    run(&mut connection, "RPUSH a1 1", b":1\r\n");
    alice.expect_reply(NO_KEY);
    assert_eq!(newest(&mut connection), "key toplevel a1 alice");
    run(&mut connection, "LLEN a1", b":1\r\n");
}

#[test]
fn sort_without_the_right_to_all_keys() {
    let (_server, mut connection, mut alice) = start("~a* +@all");
    run(&mut connection, "RPUSH a1 2 1", b":2\r\n");
    let shown = b"*1\r\n$1\r\n2\r\n";
    run(&mut alice, "SORT a1 LIMIT 0 1 DESC", shown);
    run(&mut alice, "SORT a1 BY nosort LIMIT 0 1 ASC", shown);
    for (option, line) in [
        ("GET", "SORT a1 LIMIT 0 1 ASC GET v_*"),
        ("GET", "SORT a1 BY nosort ALPHA STORE a2 GET v_*"),
        ("BY", "SORT a1 DESC LIMIT 0 1 BY w_* GET v_*"),
    ] {
        let error =
            format!("-ERR {option} option of SORT denied due to insufficient ACL permissions.\r\n");
        run(&mut alice, line, error.as_bytes());
    }
}

#[test]
fn refused_logins_are_logged() {
    let (server, mut connection, _) = start("");
    let mut other = server.connect("other: ");
    let error = b"-WRONGPASS invalid username-password pair or user is disabled.\r\n";
    run(&mut other, "HELLO 3 AUTH bob wrong", error);
    assert_eq!(newest(&mut connection), "auth toplevel HELLO bob");
    run(&mut connection, "CONFIG SET requirepass secret", OK);
    let mut last = server.connect("last: ");
    run(&mut last, "AUTH wrong", error);
    assert_eq!(newest(&mut connection), "auth toplevel AUTH default");
    run(&mut last, "AUTH carol wrong", error);
    assert_eq!(newest(&mut connection), "auth toplevel AUTH carol");
    run(&mut last, "AUTH secret", OK);
}

#[test]
fn the_third_protocol_has_maps() {
    let (_server, mut connection, mut alice) = start("");
    ask(&mut alice, &["GET key"]);
    run(&mut connection, "ACL SETROLE reader +get", OK);
    ask(&mut connection, &["HELLO 3"]);
    let log = ask(&mut connection, &["ACL LOG"]);
    assert!(
        log.starts_with("*1\r\n%10\r\n$5\r\ncount\r\n:1\r\n"),
        "{log}"
    );
    assert!(log.contains("\r\n$11\r\nage-seconds\r\n,"), "{log}");
    let role = ask(&mut connection, &["ACL GETROLE reader"]);
    assert!(role.starts_with("%6\r\n$8\r\ncommands\r\n"), "{role}");
    run(&mut connection, "ACL GETROLE absent", b"_\r\n");
}

#[test]
fn wrong_values_of_the_setting_for_channels() {
    let (_server, mut connection, _) = start("");
    let error = "-ERR CONFIG SET failed (possibly related to argument 'acl-pubsub-default') - \
        argument(s) must be one of the following: ";
    let reply = ask(&mut connection, &["CONFIG SET acl-pubsub-default all"]);
    let names = reply
        .strip_prefix(error)
        .unwrap_or_else(|| panic!("{reply}"));
    assert!(
        names.contains("allchannels") && names.contains("resetchannels"),
        "{reply}"
    );
    let shown = b"*2\r\n$18\r\nacl-pubsub-default\r\n$13\r\nresetchannels\r\n";
    run(&mut connection, "CONFIG GET acl-pubsub-default", shown);
}
