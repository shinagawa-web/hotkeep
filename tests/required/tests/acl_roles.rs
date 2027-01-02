use std::time::Duration;
use support::{Connection, MISSING, OK, OwnServer, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PONG: &[u8] = b"+PONG\r\n";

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

fn text(value: &str) -> String {
    format!("${}\r\n{value}\r\n", value.len())
}

fn list(values: &[&str]) -> String {
    let texts: String = values.iter().map(|value| text(value)).collect();
    format!("*{}\r\n{texts}", values.len())
}

#[test]
fn a_user_has_the_rights_of_its_roles() {
    let (_server, mut connection, mut alice) = start("~a* +get");
    run(&mut connection, "ACL SETROLE writer ~w* +set", OK);
    run(
        &mut connection,
        "ACL SETROLE lister ~l* &news +@list +publish",
        OK,
    );
    let refused = b"-NOPERM User alice has no permissions to run the 'set' command\r\n";
    run(&mut alice, "SET w1 1", refused);
    run(&mut connection, "ACL SETUSER alice role=writer,lister", OK);
    run(&mut alice, "SET w1 1", OK);
    run(&mut alice, "RPUSH l1 1", b":1\r\n");
    run(&mut alice, "PUBLISH news 1", b":0\r\n");
    run(&mut alice, "GET a1", MISSING);
    run(
        &mut alice,
        "SET a1 1",
        b"-NOPERM No permissions to access a key\r\n",
    );
    run(&mut connection, "ACL SETUSER alice role=lister", OK);
    run(&mut alice, "SET w1 1", refused);
    run(&mut connection, "ACL SETUSER alice resetroles", OK);
    let refused = b"-NOPERM User alice has no permissions to run the 'rpush' command\r\n";
    run(&mut alice, "RPUSH l1 1", refused);
}

#[test]
fn a_changed_role_applies_to_its_users() {
    let (_server, mut connection, mut alice) = start("");
    run(&mut connection, "ACL SETROLE reader ~a* +get", OK);
    run(&mut connection, "ACL SETUSER alice role=reader", OK);
    run(&mut alice, "GET a1", MISSING);
    run(&mut connection, "ACL SETROLE reader resetkeys ~b*", OK);
    run(
        &mut alice,
        "GET a1",
        b"-NOPERM No permissions to access a key\r\n",
    );
    run(&mut alice, "GET b1", MISSING);
}

#[test]
fn a_listener_is_disconnected_when_its_role_loses_the_channel() {
    let (_server, mut connection, mut alice) = start("+subscribe");
    run(&mut connection, "ACL SETROLE listener &news +subscribe", OK);
    run(&mut connection, "ACL SETUSER alice role=listener", OK);
    let subscribed = b"*3\r\n$9\r\nsubscribe\r\n$4\r\nnews\r\n:1\r\n";
    run(&mut alice, "SUBSCRIBE news", subscribed);
    run(&mut connection, "ACL SETROLE listener resetchannels", OK);
    let (received, is_closed) = alice.receive_for(LIMIT);
    assert!(received.is_empty() && is_closed, "{received:?}");
}

#[test]
fn roles_are_listed_before_users() {
    let (_server, mut connection, _) = start("");
    for line in [
        "ACL SETROLE second ~b +set (~c +get)",
        "ACL SETROLE first",
        "ACL SETUSER alice role=second,first,second",
    ] {
        run(&mut connection, line, OK);
    }
    let listed = list(&[
        "role first resetchannels -@all",
        "role second ~b resetchannels -@all +set (~c resetchannels -@all +get)",
        "user alice on nopass resetchannels -@all +ping role=second,first",
        "user default on nopass ~* &* +@all",
    ]);
    assert_eq!(ask(&mut connection, &["ACL LIST"]), listed);
    assert_eq!(
        ask(&mut connection, &["ACL ROLES"]),
        list(&["first", "second"])
    );
    assert_eq!(
        ask(&mut connection, &["ACL USERS"]),
        list(&["alice", "default"])
    );
    let described = ask(&mut connection, &["ACL GETUSER alice"]);
    let roles = format!("{}{}", text("roles"), list(&["second", "first"]));
    assert!(described.ends_with(&roles), "{described}");
}

#[test]
fn getrole_describes_a_role() {
    let (_server, mut connection, _) = start("");
    run(
        &mut connection,
        "ACL SETROLE reader ~a* &b +get (~c +set)",
        OK,
    );
    run(&mut connection, "ACL SETUSER alice role=reader", OK);
    let fields = |commands: &str, keys: &str, channels: &str| {
        let fields = [
            ("commands", commands),
            ("keys", keys),
            ("channels", channels),
            ("databases", "alldbs"),
        ];
        let fields = fields.iter();
        let fields = fields.map(|(name, value)| text(name) + &text(value));
        fields.collect::<String>()
    };
    let expected = [
        "*12\r\n".into(),
        fields("-@all +get", "~a*", "&b"),
        text("selectors"),
        format!("*1\r\n*8\r\n{}", fields("-@all +set", "~c", "")),
        text("users"),
        list(&["alice"]),
    ];
    let described = ask(&mut connection, &["ACL GETROLE reader"]);
    assert_eq!(described, expected.concat());
    run(&mut connection, "ACL GETROLE absent", MISSING);
}

#[test]
fn a_role_in_use_cannot_be_removed() {
    let (_server, mut connection, _) = start("");
    for line in [
        "ACL SETROLE used",
        "ACL SETROLE unused",
        "ACL SETUSER alice role=used",
    ] {
        run(&mut connection, line, OK);
    }
    let error = "-ERR Role 'used' is assigned to one or more users. Remove it from them first.\r\n";
    run(&mut connection, "ACL DELROLE unused used", error.as_bytes());
    run(&mut connection, "ACL DELROLE unused absent", b":1\r\n");
    run(&mut connection, "ACL DELUSER alice", b":1\r\n");
    run(&mut connection, "ACL DELROLE used", b":1\r\n");
    run(&mut connection, "ACL ROLES", b"*0\r\n");
}

#[test]
fn wrong_roles_are_refused() {
    let (_server, mut connection, _) = start("");
    for rule in [
        "on",
        ">secret",
        "nopass",
        "reset",
        "role=a",
        "resetroles",
        "nothing",
    ] {
        let error = format!("-ERR Error in ACL SETROLE modifier '{rule}': Syntax error\r\n");
        let line = format!("ACL SETROLE role {rule}");
        run(&mut connection, &line, error.as_bytes());
    }
    for (rule, reason) in [
        ("role=absent", "The specified ACL role does not exist"),
        ("role=", "Syntax error"),
        ("role=,a", "Syntax error"),
    ] {
        let error = format!("-ERR Error in ACL SETUSER modifier '{rule}': {reason}\r\n");
        let line = format!("ACL SETUSER alice {rule}");
        run(&mut connection, &line, error.as_bytes());
    }
    for (name, reason) in [
        ("", "Role names can't be empty"),
        ("a,b", "Role names can't contain commas"),
        ("a'b", "Role names can't contain quotes or backslashes"),
        (
            "a\tb",
            "Role names can only contain printable ASCII characters",
        ),
    ] {
        let line = format!("ACL SETROLE {name}");
        run(
            &mut connection,
            &line,
            format!("-ERR {reason}\r\n").as_bytes(),
        );
    }
    let error = b"-ERR Unmatched parenthesis in selector definition starting at '(~a'.\r\n";
    run(&mut connection, "ACL SETROLE role (~a", error);
    run(&mut connection, "ACL ROLES", b"*0\r\n");
}

#[test]
fn the_digest_follows_the_rules() {
    let (_server, mut connection, _) = start("");
    let mut digest = |line: &str| ask(&mut connection, &[line, "ACL DIGEST"]);
    let read = |reply: &str| reply.split("\r\n").nth(2).unwrap_or_default().to_string();
    let first = read(&digest("ACL SETROLE reader ~a +get"));
    assert_eq!(first.len(), 64);
    let second = read(&digest("ACL SETROLE reader resetkeys ~b"));
    assert_ne!(first, second);
    assert_eq!(read(&digest("ACL SETROLE reader resetkeys ~a")), first);
    let third = read(&digest("ACL SETUSER bob ~a +get"));
    assert_ne!(first, third);
    // Of "user default on nopass ~* &* +@all" alone.
    let alone = "19566a9119379147926cb177af97ea4c8cc6cd5ef252ae6e6a0c587ae174e731";
    assert_eq!(read(&digest("ACL DELROLE reader")).len(), 64);
    assert_eq!(read(&digest("ACL DELUSER alice bob")), alone);
}
