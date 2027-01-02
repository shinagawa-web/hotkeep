use std::time::Duration;
use support::{Connection, OK, OwnServer, request, run, start_server};

const PONG: &[u8] = b"+PONG\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const MISSING: &[u8] = b"$-1\r\n";
const NO_KEY: &[u8] = b"-NOPERM No permissions to access a key\r\n";
const NO_CHANNEL: &[u8] = b"-NOPERM No permissions to access a channel\r\n";
const LIMIT: Duration = Duration::from_secs(20);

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
    let alice = log_in(&server);
    (server, connection, alice)
}

fn log_in(server: &OwnServer) -> Connection {
    let mut alice = server.connect("alice: ");
    run(&mut alice, "AUTH alice anything", OK);
    alice
}

fn no_command(name: &str) -> String {
    format!("-NOPERM User alice has no permissions to run the '{name}' command\r\n")
}

fn expect_no_command(connection: &mut Connection, line: &str, name: &str) {
    run(connection, line, no_command(name).as_bytes());
}

fn expect_no_keys(connection: &mut Connection, lines: &[&str]) {
    lines.iter().for_each(|line| run(connection, line, NO_KEY));
}

/// Whether none of the lines is refused for a missing right.
fn expect_allowed(connection: &mut Connection, lines: &[&str]) {
    for line in lines {
        let reply = ask(connection, &[line]);
        assert!(
            !reply.contains("NOPERM") && !reply.contains("denied"),
            "{line}: {reply}"
        );
    }
}

fn expect_closed(connection: &mut Connection) {
    let (received, is_closed) = connection.receive_for(LIMIT);
    assert!(received.is_empty() && is_closed, "{received:?}");
}

#[test]
fn only_allowed_commands_run() {
    let (_server, _, mut alice) = start("~* +get +config|get");
    run(&mut alice, "GET key", MISSING);
    expect_allowed(&mut alice, &["CONFIG GET maxmemory"]);
    expect_no_command(&mut alice, "SET key value", "set");
    expect_no_command(&mut alice, "CONFIG SET maxmemory 0", "config|set");
    expect_no_command(&mut alice, "ACL WHOAMI", "acl|whoami");
}

#[test]
fn an_unknown_command_or_a_wrong_count_is_told_before_the_right() {
    let (_server, _, mut alice) = start("");
    let unknown = ask(&mut alice, &["NOTHING a"]);
    assert!(
        unknown.starts_with("-ERR unknown command 'NOTHING'"),
        "{unknown}"
    );
    let error = b"-ERR wrong number of arguments for 'get' command\r\n";
    run(&mut alice, "GET", error);
    expect_no_command(&mut alice, "GET key", "get");
}

#[test]
fn some_commands_are_always_allowed() {
    let (_server, _, mut alice) = start("");
    expect_allowed(&mut alice, &["HELLO 2", "AUTH alice again"]);
    run(&mut alice, "RESET", b"+RESET\r\n");
    run(&mut alice, "AUTH alice again", OK);
    run(&mut alice, "QUIT", OK);
    expect_closed(&mut alice);
}

#[test]
fn categories_allow_and_refuse_commands() {
    let (_server, _, mut alice) = start("~* +@string +@hash -@write");
    expect_allowed(&mut alice, &["GET key", "STRLEN key", "HGET hash field"]);
    expect_no_command(&mut alice, "SET key value", "set");
    expect_no_command(&mut alice, "HSET hash field value", "hset");
    expect_no_command(&mut alice, "LLEN list", "llen");
}

#[test]
fn a_first_argument_can_be_allowed_alone() {
    let (_server, _, mut alice) = start("+select|1");
    run(&mut alice, "SELECT 1", OK);
    expect_no_command(&mut alice, "SELECT 0", "select");
}

#[test]
fn only_keys_of_the_patterns_can_be_used() {
    let (_server, _, mut alice) = start("~a* ~[bc]? +@all");
    expect_allowed(
        &mut alice,
        &["SET a1 1", "MGET a1 b1 c2", "DBSIZE", "KEYS *"],
    );
    expect_no_keys(
        &mut alice,
        &[
            "GET d1",
            "MGET a1 d1",
            "MSET a1 1 d1 2",
            "DEL a1 d1",
            "RENAME a1 d1",
            "RPOPLPUSH a1 d1",
            "BLPOP a1 d1 0",
            "LMPOP 2 a1 d1 LEFT",
            "ZUNIONSTORE a1 2 a2 d1",
            "XREAD STREAMS a1 d1 0 0",
            "OBJECT ENCODING d1",
            "MEMORY USAGE d1",
            "XINFO STREAM d1",
            "WATCH d1",
        ],
    );
    run(&mut alice, "GET a1", b"$1\r\n1\r\n");
}

#[test]
fn reading_and_writing_are_different_rights() {
    let (_server, _, mut alice) = start("%R~r* %W~w* +@all");
    expect_allowed(
        &mut alice,
        &[
            "GET r1",
            "SET w1 1",
            "COPY r1 w2",
            "DEL w1",
            "EXISTS r1",
            "EXISTS w1",
            "TYPE w1",
        ],
    );
    expect_no_keys(
        &mut alice,
        &[
            "GET w1",
            "SET r1 1",
            "COPY w1 w2",
            "SET w1 1 GET",
            "GETDEL w1",
            "INCR w1",
            "DEL r1",
        ],
    );
}

#[test]
fn bitfield_needs_the_right_to_write_only_to_change() {
    let (_server, _, mut alice) = start("%R~r* +@all");
    expect_allowed(&mut alice, &["BITFIELD r1 GET u8 0"]);
    expect_no_keys(&mut alice, &["BITFIELD r1 SET u8 0 1"]);
}

#[test]
fn sort_reads_other_keys_only_with_the_right_to_all() {
    let (_server, mut connection, mut alice) = start("~a* +@all");
    expect_allowed(&mut alice, &["RPUSH a1 2 1", "SORT a1", "SORT a1 STORE a2"]);
    expect_no_keys(&mut alice, &["SORT a1 STORE d1"]);
    for (option, line) in [("BY", "SORT a1 BY w_*"), ("GET", "SORT_RO a1 GET v_*")] {
        let error =
            format!("-ERR {option} option of SORT denied due to insufficient ACL permissions.\r\n");
        run(&mut alice, line, error.as_bytes());
    }
    run(&mut connection, "ACL SETUSER alice %R~*", OK);
    expect_allowed(&mut alice, &["SORT a1 BY w_* GET v_*"]);
}

#[test]
fn migrate_needs_the_right_to_each_of_its_keys() {
    let (_server, _, mut alice) = start("~a* +@all");
    expect_no_keys(
        &mut alice,
        &[
            "MIGRATE 127.0.0.1 1 d1 0 100",
            "MIGRATE 127.0.0.1 1  0 100 KEYS a1 d1",
        ],
    );
}

#[test]
fn each_selector_is_tried_alone() {
    let (_server, _, mut alice) = start("~a* +get (~b* +set) (~c* +@all)");
    expect_allowed(&mut alice, &["GET a1", "SET b1 1", "SET c1 1", "GET c1"]);
    expect_no_keys(&mut alice, &["GET b1", "SET a1 1", "MGET c1 a1"]);
}

#[test]
fn only_allowed_channels_can_be_used() {
    let (_server, mut connection, mut alice) = start("&news* +@all");
    expect_allowed(&mut alice, &["PUBLISH news1 a", "SPUBLISH news1 a"]);
    for line in [
        "PUBLISH other a",
        "SPUBLISH other a",
        "SUBSCRIBE news1 other",
        "SSUBSCRIBE other",
        "PSUBSCRIBE news1*",
        "PSUBSCRIBE *",
    ] {
        run(&mut alice, line, NO_CHANNEL);
    }
    let subscribed = b"*3\r\n$10\r\npsubscribe\r\n$5\r\nnews*\r\n:1\r\n";
    run(&mut alice, "PSUBSCRIBE news*", subscribed);
    run(&mut connection, "PUBLISH news1 a", b":1\r\n");
}

#[test]
fn a_listener_that_loses_a_channel_is_disconnected() {
    let (server, mut connection, mut alice) = start("&news* &more +@all");
    let subscribed = b"*3\r\n$9\r\nsubscribe\r\n$5\r\nnews1\r\n:1\r\n";
    run(&mut alice, "SUBSCRIBE news1", subscribed);
    let mut other = log_in(&server);
    let subscribed = b"*3\r\n$9\r\nsubscribe\r\n$4\r\nmore\r\n:1\r\n";
    run(&mut other, "SUBSCRIBE more", subscribed);
    run(
        &mut connection,
        "ACL SETUSER alice resetchannels &news*",
        OK,
    );
    expect_closed(&mut other);
    run(&mut connection, "PUBLISH news1 a", b":1\r\n");
    alice.expect_reply(b"*3\r\n$7\r\nmessage\r\n$5\r\nnews1\r\n$1\r\na\r\n");
}

#[test]
fn a_change_applies_to_open_connections() {
    let (_server, mut connection, mut alice) = start("~* +get");
    expect_no_command(&mut alice, "SET key value", "set");
    run(&mut connection, "ACL SETUSER alice +set", OK);
    run(&mut alice, "SET key value", OK);
    run(&mut connection, "ACL SETUSER alice resetkeys ~a*", OK);
    run(&mut alice, "GET key", NO_KEY);
}

#[test]
fn the_user_default_can_be_limited_too() {
    let (server, mut connection, _) = start("");
    let mut other = server.connect("other: ");
    run(&mut connection, "ACL SETUSER default -set", OK);
    let error = b"-NOPERM User default has no permissions to run the 'set' command\r\n";
    run(&mut other, "SET key value", error);
    run(
        &mut connection,
        "ACL SETUSER default +set resetkeys ~a*",
        OK,
    );
    run(&mut other, "SET key value", NO_KEY);
    run(&mut other, "MGET a1 key", NO_KEY);
    run(&mut other, "SET a1 value", OK);
}

#[test]
fn a_refused_command_spoils_a_transaction() {
    let (_server, _, mut alice) = start("~a* &news +@all -incr");
    for (line, error) in [
        ("SET d1 1", NO_KEY),
        ("INCR a1", no_command("incr").as_bytes()),
        ("PUBLISH other a", NO_CHANNEL),
    ] {
        run(&mut alice, "MULTI", OK);
        run(&mut alice, "SET a1 1", QUEUED);
        run(&mut alice, line, error);
        let discarded = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
        run(&mut alice, "EXEC", discarded);
    }
    run(&mut alice, "GET a1", MISSING);
}

#[test]
fn rights_are_checked_again_when_a_transaction_runs() {
    let (_server, mut connection, mut alice) = start("~* &* +@all");
    run(&mut alice, "MULTI", OK);
    for line in [
        "SET a1 1",
        "SET d1 1",
        "INCR a1",
        "PUBLISH other a",
        "GET a1",
    ] {
        run(&mut alice, line, QUEUED);
    }
    let rules = "ACL SETUSER alice resetkeys ~a* resetchannels -incr";
    run(&mut connection, rules, OK);
    let error = |reason: &str| {
        format!(
            "-NOPERM ACLs rules changed between the moment the transaction was accumulated and \
             the EXEC call. This command is no longer allowed for the following reason: {reason}\
             \r\n"
        )
    };
    let replies = [
        "*5\r\n+OK\r\n".into(),
        error("no permission to touch the specified keys"),
        error("no permission to execute the command or subcommand"),
        error("no permission to access one of the channels used as arguments"),
        "$1\r\n1\r\n".into(),
    ];
    run(&mut alice, "EXEC", replies.concat().as_bytes());
}

#[test]
fn a_script_has_the_rights_of_its_caller() {
    let (_server, _, mut alice) = start("~a* &news +@all -incr");
    let mut eval = |script: &str, keys: &[&str]| {
        let count = keys.len().to_string();
        let mut words = vec![&b"EVAL"[..], script.as_bytes(), count.as_bytes()];
        words.extend(keys.iter().map(|key| key.as_bytes()));
        alice.send(&[request(&words), split("PING")].concat());
        let mut received = Vec::new();
        while !received.ends_with(PONG) {
            received.extend(alice.receive_exactly(1));
        }
        String::from_utf8(received).unwrap()
    };
    let done = eval("return redis.call('SET', KEYS[1], 1)", &["a1"]);
    assert!(done.starts_with("+OK"), "{done}");
    let refused = eval("return 1", &["d1"]);
    assert!(
        refused.starts_with("-NOPERM No permissions to access a key"),
        "{refused}"
    );
    for (script, reason) in [
        (
            "return redis.call('GET', 'd1')",
            "No permissions to access a key",
        ),
        (
            "return redis.call('PUBLISH', 'other', 1)",
            "No permissions to access a channel",
        ),
        (
            "return redis.call('INCR', 'a1')",
            "User alice has no permissions to run the 'incr' command",
        ),
    ] {
        let refused = eval(script, &[]);
        assert!(
            refused.starts_with("-ERR ACL failure in script: "),
            "{refused}"
        );
        assert!(refused.contains(reason), "{refused}");
    }
    let caught = eval("return redis.pcall('GET', 'd1')['err']", &[]);
    assert!(caught.contains("ACL failure in script"), "{caught}");
    let checked = "return {redis.acl_check_cmd('GET', 'a1'), redis.acl_check_cmd('GET', 'd1'), 1}";
    let checked = eval(checked, &[]);
    assert!(
        checked.starts_with("*3\r\n:1\r\n$-1\r\n:1\r\n"),
        "{checked}"
    );
    let unknown = eval("return redis.acl_check_cmd('NOTHING')", &[]);
    assert!(
        unknown.contains("Invalid command passed to server.acl_check_cmd()"),
        "{unknown}"
    );
}

#[test]
fn dryrun_tells_whether_a_user_may_run_a_command() {
    let (_server, mut connection, _) = start("~a* &news +@all -set");
    for (line, reply) in [
        ("GET a1", "+OK"),
        (
            "GET d1",
            "User alice has no permissions to access the 'd1' key",
        ),
        (
            "SET a1 1",
            "User alice has no permissions to run the 'set' command",
        ),
        (
            "PUBLISH other 1",
            "User alice has no permissions to access the 'other' channel",
        ),
        ("NOTHING", "-ERR Command 'NOTHING' not found"),
        ("GET", "-ERR wrong number of arguments for 'get' command"),
    ] {
        let asked = ask(&mut connection, &[&format!("ACL DRYRUN alice {line}")]);
        assert_eq!(
            asked.trim_end().rsplit("\r\n").next(),
            Some(reply),
            "{line}"
        );
    }
    let error = b"-ERR User 'bob' not found\r\n";
    run(&mut connection, "ACL DRYRUN bob GET a1", error);
    run(&mut connection, "GET a1", MISSING);
}

#[test]
fn a_waiting_client_is_not_served_after_it_loses_the_right() {
    let (_server, mut connection, mut alice) = start("~* +@all");
    alice.send(&split("BLPOP list 0"));
    while !ask(&mut connection, &["CLIENT LIST"]).contains("cmd=blpop") {}
    run(&mut connection, "ACL SETUSER alice resetkeys", OK);
    run(&mut connection, "RPUSH list a", b":1\r\n");
    alice.expect_reply(NO_KEY);
    run(&mut connection, "LLEN list", b":1\r\n");
}
