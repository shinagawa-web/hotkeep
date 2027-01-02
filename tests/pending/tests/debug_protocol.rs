use support::{Connection, OK, OwnServer, request, run, start_server_with};

const BIG: &str = "1234567999999999999999999999999999999";
const AFTER: &str = "$39\r\nSome real reply following the attribute\r\n";
const NO_KIND: &str = "-ERR Wrong protocol type name. Please use one of the following: \
    string|integer|double|bignum|null|array|set|map|attrib|push|verbatim|true|false";

fn start() -> (OwnServer, Connection) {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let connection = server.connect("");
    (server, connection)
}

fn start_with_scripts() -> (OwnServer, Connection) {
    let (server, mut connection) = start();
    run(&mut connection, "DEBUG SET-DISABLE-DENY-SCRIPTS 1", OK);
    (server, connection)
}

fn use_new_protocol(connection: &mut Connection) {
    connection.send(b"HELLO 3\r\nPING\r\n");
    let mut reply = Vec::new();
    while !reply.ends_with(b"+PONG\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
}

fn eval(connection: &mut Connection, script: &str, reply: &str) {
    println!("{script}");
    connection.send(&request(&[b"EVAL", script.as_bytes(), b"0"]));
    connection.expect_reply(reply.as_bytes());
}

fn expect_kinds(connection: &mut Connection, kinds: &[(&str, &str)]) {
    for (kind, reply) in kinds {
        println!("{kind}");
        run(
            connection,
            &format!("DEBUG PROTOCOL {kind}"),
            reply.as_bytes(),
        );
    }
}

fn expect_in_scripts(connection: &mut Connection, start: &str, kinds: &[(&str, &str)]) {
    for (kind, reply) in kinds {
        let script = format!("{start} return redis.call('debug', 'protocol', '{kind}')");
        eval(connection, &script, reply);
    }
}

#[test]
fn kinds_in_resp2() {
    let (_server, mut connection) = start();
    expect_kinds(
        &mut connection,
        &[
            ("string", "$11\r\nHello World\r\n"),
            ("INTEGER", ":12345\r\n"),
            ("array", "*3\r\n:0\r\n:1\r\n:2\r\n"),
            ("false", ":0\r\n"),
            ("verbatim", "$25\r\nThis is a verbatim\nstring\r\n"),
            ("attrib", AFTER),
            ("push", "-ERR RESP2 is not supported by this command\r\n"),
            ("other", &format!("{NO_KIND}\r\n")),
        ],
    );
}

#[test]
fn kinds_in_resp3() {
    let (_server, mut connection) = start();
    use_new_protocol(&mut connection);
    let attribute = "|1\r\n$14\r\nkey-popularity\r\n*2\r\n$7\r\nkey:123\r\n:90\r\n";
    let text = "$40\r\nSome real reply following the push reply\r\n";
    expect_kinds(
        &mut connection,
        &[
            ("string", "$11\r\nHello World\r\n"),
            ("integer", ":12345\r\n"),
            ("array", "*3\r\n:0\r\n:1\r\n:2\r\n"),
            ("false", "#f\r\n"),
            ("verbatim", "=29\r\ntxt:This is a verbatim\nstring\r\n"),
            ("attrib", &format!("{attribute}{AFTER}")),
            (
                "push",
                &format!("{text}>2\r\n$16\r\nserver-cpu-usage\r\n:42\r\n"),
            ),
            ("other", &format!("{NO_KIND}\r\n")),
        ],
    );
}

#[test]
fn scripts_get_the_kinds_in_resp2() {
    let (_server, mut connection) = start_with_scripts();
    let kinds = [
        ("integer", ":12345\r\n"),
        ("double", "$5\r\n3.141\r\n"),
        ("bignum", &format!("$37\r\n{BIG}\r\n")),
        ("true", ":1\r\n"),
        ("false", ":0\r\n"),
        ("null", "$-1\r\n"),
        ("verbatim", "$25\r\nThis is a verbatim\nstring\r\n"),
        ("attrib", AFTER),
    ];
    expect_in_scripts(&mut connection, "", &kinds);
    expect_in_scripts(&mut connection, "redis.setresp(3)", &kinds);
    eval(
        &mut connection,
        "return redis.call('debug', 'protocol', 'other')",
        &format!("{NO_KIND} script: on @user_script:1.\r\n"),
    );
}

#[test]
fn scripts_get_the_kinds_in_resp3() {
    let (_server, mut connection) = start_with_scripts();
    use_new_protocol(&mut connection);
    let kinds = [
        ("bignum", &*format!("({BIG}\r\n")),
        ("true", "#t\r\n"),
        ("false", "#f\r\n"),
        ("null", "_\r\n"),
        ("verbatim", "=29\r\ntxt:This is a verbatim\nstring\r\n"),
        ("attrib", AFTER),
    ];
    expect_in_scripts(&mut connection, "redis.setresp(3)", &kinds);
}

#[test]
fn scripts_see_the_parts_of_a_reply() {
    let (_server, mut connection) = start_with_scripts();
    let start = "redis.setresp(3) local reply = redis.call('debug', 'protocol', ";
    let cases = [
        (
            "'bignum') return reply.big_number",
            format!("$37\r\n{BIG}\r\n"),
        ),
        ("'true') return tostring(reply)", "$4\r\ntrue\r\n".into()),
        ("'false') return tostring(reply)", "$5\r\nfalse\r\n".into()),
        (
            "'verbatim') return reply.verbatim_string.format",
            "$3\r\ntxt\r\n".into(),
        ),
        ("'attrib') return type(reply)", "$6\r\nstring\r\n".into()),
    ];
    for (end, reply) in &cases {
        eval(&mut connection, &format!("{start}{end}"), reply);
    }
}

#[test]
fn scripts_may_call_debug_only_when_allowed() {
    let (_server, mut connection) = start();
    let script = "return redis.call('debug', 'protocol', 'integer')";
    let refused = "-ERR This Valkey command is not allowed from script \
        script: on @user_script:1.\r\n";
    for (given, reply) in [("1", ":12345\r\n"), ("0", refused)] {
        let line = format!("DEBUG SET-DISABLE-DENY-SCRIPTS {given}");
        run(&mut connection, &line, OK);
        eval(&mut connection, script, reply);
    }
}
