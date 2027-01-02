use std::time::Duration;
use support::{Connection, OK, OwnServer, request, run, start_server};

const PONG: &[u8] = b"+PONG\r\n";
const WRONG: &str = "-WRONGPASS invalid username-password pair or user is disabled.\r\n";
const SECRET: &str = "2bb80d537b1da3e38bd30361aa855686bde0eacd7162fef6a25fe97bf527a25b";
const OTHER: &str = "d9298a10d1b0735837dc4bd85dac641b0f3cef27a47e5d53a54f2f3f5b2fcffa";
const LIMIT: Duration = Duration::from_secs(20);

fn split(line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    request(&words)
}

/// The replies to the lines, whatever they are. The user must be allowed to use PING.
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

fn text(value: &str) -> String {
    format!("${}\r\n{value}\r\n", value.len())
}

fn list(values: &[&str]) -> String {
    let texts: String = values.iter().map(|value| text(value)).collect();
    format!("*{}\r\n{texts}", values.len())
}

fn start() -> (OwnServer, Connection) {
    let server = start_server();
    let connection = server.connect("");
    (server, connection)
}

/// Sets the rules of a new user and compares its line in ACL LIST.
fn expect_rules(rules: &str, shown: &str) {
    let (_server, mut connection) = start();
    let line = format!("ACL SETUSER alice {rules}");
    run(&mut connection, line.trim_end(), OK);
    let listed = list(&[
        &format!("user alice {shown}"),
        "user default on nopass ~* &* +@all",
    ]);
    assert_eq!(ask(&mut connection, &["ACL LIST"]), listed, "{rules}");
}

fn expect_refused(rule: &str, reason: &str) {
    let (_server, mut connection) = start();
    let error = format!("-ERR Error in ACL SETUSER modifier '{rule}': {reason}\r\n");
    let line = format!("ACL SETUSER alice on +get {rule}");
    run(&mut connection, &line, error.as_bytes());
    run(&mut connection, "ACL USERS", list(&["default"]).as_bytes());
}

fn expect_closed(connection: &mut Connection) {
    let (received, is_closed) = connection.receive_for(LIMIT);
    assert!(received.is_empty() && is_closed, "{received:?}");
}

#[test]
fn a_connection_starts_as_the_user_default() {
    let (_server, mut connection) = start();
    run(&mut connection, "ACL WHOAMI", b"$7\r\ndefault\r\n");
    run(&mut connection, "ACL USERS", list(&["default"]).as_bytes());
    let rules = list(&["user default on nopass ~* &* +@all"]);
    run(&mut connection, "ACL LIST", rules.as_bytes());
}

#[test]
fn a_new_user_may_do_nothing() {
    expect_rules("", "off resetchannels -@all");
}

#[test]
fn rules_are_listed_in_a_fixed_order() {
    expect_rules(
        "+get +@list ~a* &news* %R~b* %W~c* nopass on",
        "on nopass ~a* %R~b* %W~c* resetchannels &news* -@all +get +@list",
    );
    expect_rules(
        "allcommands allkeys allchannels -FLUSHALL -@dangerous",
        "off ~* &* +@all -flushall -@dangerous",
    );
    expect_rules("%RW~a %r~b %w~b", "off ~a ~b resetchannels -@all");
}

#[test]
fn a_later_rule_replaces_an_earlier_one_for_the_same_command() {
    expect_rules("+get +set -get", "off resetchannels -@all +set -get");
    expect_rules(
        "+config|get +config|set +config",
        "off resetchannels -@all +config",
    );
    expect_rules(
        "+@all -config +config|get",
        "off resetchannels +@all -config +config|get",
    );
    expect_rules("+get +set nocommands", "off resetchannels -@all");
    expect_rules("+select|0", "off resetchannels -@all +select|0");
}

#[test]
fn keys_channels_and_passwords_can_be_taken_back() {
    expect_rules("~a ~b resetkeys ~c", "off ~c resetchannels -@all");
    expect_rules("&a &b resetchannels &c", "off resetchannels &c -@all");
    expect_rules(
        ">secret >other <secret",
        &format!("off #{OTHER} resetchannels -@all"),
    );
    expect_rules(&format!(">secret !{SECRET}"), "off resetchannels -@all");
    expect_rules(">secret resetpass", "off resetchannels -@all");
    expect_rules(
        "on >secret allkeys allchannels +get reset",
        "off resetchannels -@all",
    );
}

#[test]
fn passwords_are_shown_as_their_hash_only() {
    expect_rules(">secret", &format!("off #{SECRET} resetchannels -@all"));
    expect_rules(
        &format!("#{SECRET}"),
        &format!("off #{SECRET} resetchannels -@all"),
    );
    expect_rules(
        "nopass >secret",
        &format!("off #{SECRET} resetchannels -@all"),
    );
    expect_rules(">secret nopass", "off nopass resetchannels -@all");
}

#[test]
fn a_selector_has_rules_of_its_own() {
    expect_rules(
        "~a +get (~b +set) ( %R~c +@read )",
        "off ~a resetchannels -@all +get (~b resetchannels -@all +set) \
         (%R~c resetchannels -@all +@read)",
    );
    expect_rules("(~b +set) clearselectors", "off resetchannels -@all");
}

#[test]
fn a_wrong_rule_changes_nothing() {
    expect_refused("+nothing", "Unknown command or category name in ACL");
    expect_refused("+@nothing", "Unknown command or category name in ACL");
    expect_refused("+config|nothing", "Unknown command or category name in ACL");
    expect_refused("nothing", "Syntax error");
    expect_refused("%~a", "Syntax error");
    expect_refused("%X~a", "Syntax error");
    expect_refused("+get|", "Syntax error");
    expect_refused(
        "+config|get|a",
        "Allowing first-arg of a subcommand is not supported",
    );
    expect_refused(
        "<absent",
        "The password you are trying to remove from the user does not exist",
    );
    let hash = "The password hash must be exactly 64 characters and contain only lowercase \
                hexadecimal characters";
    expect_refused("#abc", hash);
    expect_refused(&format!("#{}", SECRET.to_uppercase()), hash);
}

#[test]
fn a_pattern_after_all_keys_or_channels_is_refused() {
    let (_server, mut connection) = start();
    let asked = ask(&mut connection, &["ACL SETUSER alice allkeys ~a"]);
    let keys = "-ERR Error in ACL SETUSER modifier '~a': Adding a pattern after the * pattern (or \
                the 'allkeys' flag) is not valid and does not have any effect. Try 'resetkeys' to \
                start with an empty list of patterns\r\n";
    assert_eq!(asked, keys);
    let asked = ask(&mut connection, &["ACL SETUSER alice allchannels &a"]);
    let channels = "-ERR Error in ACL SETUSER modifier '&a': Adding a pattern after the * pattern \
                    (or the 'allchannels' flag) is not valid and does not have any effect. Try \
                    'resetchannels' to start with an empty list of channels\r\n";
    assert_eq!(asked, channels);
    let asked = ask(&mut connection, &["ACL SETUSER alice (~a +get"]);
    let open = "-ERR Unmatched parenthesis in acl selector starting at '(~a'.\r\n";
    assert_eq!(asked, open);
}

#[test]
fn names_of_users_have_no_spaces() {
    let (_server, mut connection) = start();
    let error = "-ERR Usernames can't contain spaces or null characters\r\n";
    for name in [&b"a b"[..], b"a\0b"] {
        connection.send(&request(&[b"ACL", b"SETUSER", name]));
        connection.expect_reply(error.as_bytes());
    }
}

#[test]
fn getuser_describes_a_user() {
    let (_server, mut connection) = start();
    let rules = "ACL SETUSER alice on >secret ~a* %R~b &c +get (~d +set)";
    run(&mut connection, rules, OK);
    let selector = [
        text("commands"),
        text("-@all +set"),
        text("keys"),
        text("~d"),
        text("channels"),
        text(""),
        text("databases"),
        text("alldbs"),
    ];
    let expected = [
        text("flags"),
        list(&["on"]),
        text("passwords"),
        list(&[SECRET]),
        text("commands"),
        text("-@all +get"),
        text("keys"),
        text("~a* %R~b"),
        text("channels"),
        text("&c"),
        text("databases"),
        text("alldbs"),
        text("selectors"),
        format!("*1\r\n*8\r\n{}", selector.concat()),
        text("roles"),
        list(&[]),
    ];
    let described = ask(&mut connection, &["ACL GETUSER alice"]);
    assert_eq!(described, format!("*16\r\n{}", expected.concat()));
    run(&mut connection, "ACL GETUSER bob", b"$-1\r\n");
    let described = ask(&mut connection, &["HELLO 3", "ACL GETUSER alice"]);
    let start = format!("%8\r\n{}~1\r\n{}", text("flags"), text("on"));
    assert!(described.contains(&start), "{described}");
    assert!(
        described.contains(&format!("*1\r\n%4\r\n{}", selector.concat())),
        "{described}"
    );
}

#[test]
fn a_user_logs_in_with_any_of_its_passwords() {
    let (server, mut connection) = start();
    let rules = "ACL SETUSER alice on >secret >other +ping +acl|whoami";
    run(&mut connection, rules, OK);
    for password in ["secret", "other"] {
        let mut alice = server.connect("alice: ");
        run(&mut alice, &format!("AUTH alice {password}"), OK);
        run(&mut alice, "ACL WHOAMI", b"$5\r\nalice\r\n");
    }
    let mut alice = server.connect("alice: ");
    for line in [
        "AUTH alice wrong",
        "AUTH bob secret",
        &format!("AUTH alice {SECRET}"),
    ] {
        run(&mut alice, line, WRONG.as_bytes());
    }
    run(&mut alice, "ACL WHOAMI", b"$7\r\ndefault\r\n");
}

#[test]
fn a_user_that_is_off_cannot_log_in_but_stays_logged_in() {
    let (server, mut connection) = start();
    run(&mut connection, "ACL SETUSER alice on nopass +ping", OK);
    let mut alice = server.connect("alice: ");
    run(&mut alice, "AUTH alice anything", OK);
    run(&mut connection, "ACL SETUSER alice off", OK);
    run(&mut alice, "PING", PONG);
    run(&mut connection, "AUTH alice anything", WRONG.as_bytes());
    run(&mut connection, "ACL SETUSER alice on resetpass", OK);
    run(&mut connection, "AUTH alice anything", WRONG.as_bytes());
}

#[test]
fn hello_logs_a_user_in() {
    let (server, mut connection) = start();
    run(
        &mut connection,
        "ACL SETUSER alice on >secret +@connection +acl",
        OK,
    );
    let mut alice = server.connect("alice: ");
    run(&mut alice, "HELLO 3 AUTH alice wrong", WRONG.as_bytes());
    let greeted = ask(&mut alice, &["HELLO 3 AUTH alice secret SETNAME here"]);
    assert!(greeted.starts_with('%'), "{greeted}");
    run(&mut alice, "ACL WHOAMI", b"$5\r\nalice\r\n");
    run(&mut alice, "CLIENT GETNAME", b"$4\r\nhere\r\n");
    run(&mut alice, "RESET", b"+RESET\r\n");
    run(&mut alice, "ACL WHOAMI", b"$7\r\ndefault\r\n");
}

#[test]
fn a_removed_user_is_disconnected() {
    let (server, mut connection) = start();
    run(&mut connection, "ACL SETUSER alice on nopass +ping", OK);
    run(&mut connection, "ACL SETUSER bob", OK);
    let mut alice = server.connect("alice: ");
    run(&mut alice, "AUTH alice anything", OK);
    run(&mut alice, "PING", PONG);
    let error = b"-ERR The 'default' user cannot be removed\r\n";
    run(&mut connection, "ACL DELUSER alice default", error);
    run(&mut alice, "PING", PONG);
    run(&mut connection, "ACL DELUSER alice bob carol", b":2\r\n");
    expect_closed(&mut alice);
    run(&mut connection, "ACL USERS", list(&["default"]).as_bytes());
}

#[test]
fn a_connection_that_removes_its_own_user_gets_the_reply() {
    let (server, mut connection) = start();
    run(&mut connection, "ACL SETUSER alice on nopass +@all", OK);
    let mut alice = server.connect("alice: ");
    run(&mut alice, "AUTH alice anything", OK);
    run(&mut alice, "ACL DELUSER alice", b":1\r\n");
    expect_closed(&mut alice);
}

#[test]
fn the_password_of_default_is_the_setting_requirepass() {
    let (server, mut connection) = start();
    run(&mut connection, "CONFIG SET requirepass secret", OK);
    let listed = list(&[&format!("user default on #{SECRET} ~* &* +@all")]);
    run(&mut connection, "ACL LIST", listed.as_bytes());
    let mut other = server.connect("other: ");
    run(
        &mut other,
        "GET key",
        b"-NOAUTH Authentication required.\r\n",
    );
    run(&mut other, "AUTH default secret", OK);
    run(&mut other, "AUTH secret", OK);
    run(&mut connection, "CONFIG SET requirepass ", OK);
    let listed = list(&["user default on nopass ~* &* +@all"]);
    run(&mut connection, "ACL LIST", listed.as_bytes());
}

#[test]
fn a_password_set_for_default_is_asked_of_new_connections() {
    let (server, mut connection) = start();
    run(&mut connection, "ACL SETUSER default >secret", OK);
    run(&mut connection, "PING", PONG);
    let mut other = server.connect("other: ");
    run(
        &mut other,
        "GET key",
        b"-NOAUTH Authentication required.\r\n",
    );
    run(&mut other, "AUTH secret", OK);
    run(&mut other, "GET key", b"$-1\r\n");
    run(&mut connection, "ACL SETUSER default off", OK);
    let mut third = server.connect("third: ");
    run(
        &mut third,
        "GET key",
        b"-NOAUTH Authentication required.\r\n",
    );
    run(&mut third, "AUTH secret", WRONG.as_bytes());
}

#[test]
fn cat_lists_categories_and_their_commands() {
    let (_server, mut connection) = start();
    let categories = ask(&mut connection, &["ACL CAT"]);
    for name in [
        "keyspace",
        "read",
        "sortedset",
        "pubsub",
        "dangerous",
        "scripting",
    ] {
        assert!(categories.contains(&text(name)), "{categories}");
    }
    let commands = ask(&mut connection, &["ACL CAT Scripting"]);
    for name in [
        "eval",
        "evalsha_ro",
        "script|load",
        "fcall",
        "function|stats",
    ] {
        assert!(commands.contains(&text(name)), "{commands}");
    }
    assert!(!commands.contains(&text("get")), "{commands}");
    let error = b"-ERR Unknown category 'nothing'\r\n";
    run(&mut connection, "ACL CAT nothing", error);
}

#[test]
fn genpass_makes_passwords_of_the_asked_length() {
    let (_server, mut connection) = start();
    for (line, length) in [
        ("ACL GENPASS", 64),
        ("ACL GENPASS 1", 1),
        ("ACL GENPASS 5", 2),
        ("ACL GENPASS 4096", 1024),
    ] {
        let [first, second] = [0; 2].map(|_| ask(&mut connection, &[line]));
        let (start, password) = first.trim_end().split_once("\r\n").unwrap();
        assert_eq!(start, format!("${length}"));
        assert_eq!(password.len(), length);
        assert!(
            password
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        );
        assert!(length < 8 || first != second);
    }
    let error = "-ERR ACL GENPASS argument must be the number of bits for the output password, a \
                 positive number up to 4096\r\n";
    for line in ["ACL GENPASS 0", "ACL GENPASS 4097"] {
        run(&mut connection, line, error.as_bytes());
    }
    let error = b"-ERR value is not an integer or out of range\r\n";
    run(&mut connection, "ACL GENPASS a", error);
}

#[test]
fn rules_and_passwords_do_not_show_in_the_slow_log() {
    let (_server, mut connection) = start();
    run(&mut connection, "CONFIG SET slowlog-log-slower-than 0", OK);
    ask(
        &mut connection,
        &[
            "ACL SETUSER alice on >hidden",
            "ACL GETUSER alice",
            "ACL DELUSER alice",
        ],
    );
    let log = ask(&mut connection, &["SLOWLOG GET -1"]);
    for name in ["SETUSER", "GETUSER", "DELUSER"] {
        assert!(log.contains(name), "{log}");
    }
    assert!(log.contains("(redacted)"), "{log}");
    assert!(!log.contains("alice") && !log.contains("hidden"), "{log}");
}

#[test]
fn clients_are_listed_and_ended_by_user() {
    let (server, mut connection) = start();
    run(&mut connection, "ACL SETUSER alice on nopass +ping", OK);
    let mut alice = server.connect("alice: ");
    run(&mut alice, "AUTH alice anything", OK);
    let clients = ask(&mut connection, &["CLIENT LIST"]);
    assert_eq!(clients.matches(" user=alice ").count(), 1, "{clients}");
    assert_eq!(clients.matches(" user=default ").count(), 1, "{clients}");
    let error = b"-ERR No such user 'bob'\r\n";
    run(&mut connection, "CLIENT KILL USER bob", error);
    run(&mut connection, "CLIENT KILL USER alice", b":1\r\n");
    expect_closed(&mut alice);
}
