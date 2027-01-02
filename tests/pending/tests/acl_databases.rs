use support::{Connection, OK, OwnServer, request, run, start_server};

const PONG: &[u8] = b"+PONG\r\n";
const NO_DATABASE: &[u8] = b"-NOPERM No permissions to access database\r\n";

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

fn expect_allowed(connection: &mut Connection, lines: &[&str]) {
    for line in lines {
        let reply = ask(connection, &[line]);
        assert!(!reply.contains("NOPERM"), "{line}: {reply}");
    }
}

fn expect_refused(connection: &mut Connection, lines: &[&str]) {
    lines
        .iter()
        .for_each(|line| run(connection, line, NO_DATABASE));
}

fn show(connection: &mut Connection) -> String {
    ask(connection, &["ACL LIST"])
        .split("\r\n")
        .nth(2)
        .unwrap()
        .into()
}

#[test]
fn only_the_named_databases_can_be_used() {
    let (_server, _, mut alice) = start("~* +@all db=1,2");
    expect_refused(
        &mut alice,
        &[
            "GET key",
            "SET key 1",
            "SELECT 0",
            "DBSIZE",
            "FLUSHDB",
            "SCAN 0",
        ],
    );
    expect_allowed(
        &mut alice,
        &["SELECT 1", "SET key 1", "GET key", "DBSIZE", "SELECT 2"],
    );
    expect_allowed(&mut alice, &["SET key 1", "TIME"]);
}

#[test]
fn commands_that_name_another_database_need_the_right_to_it() {
    let (_server, _, mut alice) = start("~* +@all db=1,2");
    run(&mut alice, "SELECT 1", OK);
    expect_refused(
        &mut alice,
        &[
            "MOVE key 3",
            "COPY key other DB 3",
            "COPY key other DB 3 DB 2",
            "COPY key other DB 2 DB 3",
            "SWAPDB 1 3",
            "SWAPDB 3 1",
            "FLUSHALL",
        ],
    );
    let moves = [
        "SET key 1",
        "COPY key other DB 2",
        "MOVE key 2",
        "SWAPDB 1 2",
    ];
    expect_allowed(&mut alice, &moves);
}

#[test]
fn commands_that_copy_need_the_right_to_their_own_database_too() {
    let (_server, _, mut alice) = start("~* +@all db=1");
    expect_refused(&mut alice, &["MOVE key 1", "COPY key other DB 1"]);
}

#[test]
fn rules_of_databases_are_shown() {
    let (_server, mut connection, _) = start("");
    for (rules, shown) in [
        ("db=3,1,3", " resetchannels db=1,3 -@all +ping"),
        ("db=2", " resetchannels db=2 -@all +ping"),
        ("resetdbs", " resetchannels resetdbs -@all +ping"),
        ("alldbs", " resetchannels -@all +ping"),
    ] {
        run(&mut connection, &format!("ACL SETUSER alice {rules}"), OK);
        let line = show(&mut connection);
        assert_eq!(line, format!("user alice on nopass{shown}"));
    }
    let described = ask(
        &mut connection,
        &["ACL SETUSER alice db=1,2", "ACL GETUSER alice"],
    );
    assert!(
        described.contains("databases\r\n$6\r\ndb=1,2\r\n"),
        "{described}"
    );
}

#[test]
fn wrong_databases_are_refused() {
    let (_server, mut connection, _) = start("db=1");
    for (rule, reason) in [
        ("db=", "Syntax error"),
        ("db=1,", "Syntax error"),
        ("db=,1", "Syntax error"),
        ("db=1,,2", "Syntax error"),
        ("db=a", "Syntax error"),
        ("db=-1", "The provided database ID is out of range"),
        ("db=2147483648", "The provided database ID is out of range"),
    ] {
        let error = format!("-ERR Error in ACL SETUSER modifier '{rule}': {reason}\r\n");
        let line = format!("ACL SETUSER alice {rule}");
        run(&mut connection, &line, error.as_bytes());
    }
    assert!(show(&mut connection).contains(" db=1 "));
}

#[test]
fn a_transaction_is_checked_in_the_database_it_selects() {
    let (_server, _, mut alice) = start("~* +@all db=1");
    let replies = [&b"+OK\r\n"[..], b"+QUEUED\r\n", b"+QUEUED\r\n"];
    for (line, reply) in ["MULTI", "SELECT 1", "SET key 1"].iter().zip(replies) {
        run(&mut alice, line, reply);
    }
    run(&mut alice, "EXEC", b"*2\r\n+OK\r\n+OK\r\n");
}

#[test]
fn dryrun_names_the_database() {
    let (_server, mut connection, _) = start("~* +@all db=1");
    let asked = ask(&mut connection, &["ACL DRYRUN alice SELECT 2"]);
    assert!(
        asked.contains("User alice has no permissions to access database 2"),
        "{asked}"
    );
    run(&mut connection, "ACL DRYRUN alice SELECT 1", OK);
}
