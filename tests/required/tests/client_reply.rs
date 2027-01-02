use support::{
    Connection, MISSING, OK, bulk, check, connect, exchange, on_connection, on_connections,
    request, run, set, start_server_with, until_closed,
};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const PONG: &[u8] = b"+PONG\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const ARGUMENTS: &[u8] = b"-ERR wrong number of arguments for 'client|reply' command\r\n";
const NOT_IN_MULTI: &[u8] = b"-ERR Command 'client|reply' not allowed inside a transaction\r\n";
const NOT_IN_SCRIPTS: &[u8] = b"-ERR This Valkey command is not allowed from script\r\n";
const NO_AUTH: &[u8] = b"-NOAUTH Authentication required.\r\n";
const SILENT: &[u8] = b"";

fn words(line: &str) -> Vec<u8> {
    request(&line.split(' ').map(str::as_bytes).collect::<Vec<_>>())
}

fn pipeline(lines: &[&str]) -> Vec<u8> {
    lines.iter().flat_map(|line| words(line)).collect()
}

fn check_pipeline(lines: &[&str], reply: &[u8]) {
    on_connection(|connection| exchange(connection, &pipeline(lines), reply));
}

fn hello_3(connection: &mut Connection) {
    connection.send(&pipeline(&["HELLO 3", "PING"]));
    let mut reply = Vec::new();
    while !reply.ends_with(PONG) {
        reply.extend(connection.receive_exactly(1));
    }
}

fn push(kind: char, words: &[&str]) -> Vec<u8> {
    let mut push = format!("{kind}3\r\n").into_bytes();
    for word in words {
        match word.strip_prefix(':') {
            Some(_) => push.extend(format!("{word}\r\n").into_bytes()),
            None => push.extend(bulk(word.as_bytes())),
        }
    }
    push
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap()
}

fn expect_line_of_monitor(connection: &mut Connection, text: &str) {
    let line = read_line(connection);
    assert!(line.contains(text), "no {text} in {line:?}");
}

fn wait_until_blocked(asker: &mut Connection, name: &str) {
    for _ in 0..1000 {
        asker.send(&pipeline(&["CLIENT LIST FLAGS b"]));
        let length = read_line(asker);
        let length = length.trim_start_matches('$').trim_end().parse().unwrap();
        let list = asker.receive_exactly(length);
        asker.expect_reply(b"\r\n");
        if String::from_utf8(list).unwrap().contains(name) {
            return;
        }
    }
    panic!("{name} does not wait");
}

#[test]
fn on_answers() {
    check(&[
        ("CLIENT REPLY ON", OK),
        ("client reply on", OK),
        ("Client Reply oN", OK),
        ("PING", PONG),
    ]);
}

#[test]
fn off_silences_all_until_on() {
    check(&[
        ("CLIENT REPLY OFF", SILENT),
        ("PING", SILENT),
        ("SET reply-off value", SILENT),
        ("GET reply-off", SILENT),
        ("NOPE", SILENT),
        ("GET", SILENT),
        ("CLIENT REPLY maybe", SILENT),
        ("CLIENT REPLY", SILENT),
        ("client reply off", SILENT),
        ("CLIENT REPLY ON", OK),
        ("GET reply-off", b"$5\r\nvalue\r\n"),
    ]);
}

#[test]
fn skip_silences_one_command() {
    check(&[
        ("SET reply-skip value", OK),
        ("CLIENT REPLY SKIP", SILENT),
        ("GET reply-skip", SILENT),
        ("GET reply-skip", b"$5\r\nvalue\r\n"),
        ("client reply skip", SILENT),
        ("DEL reply-skip", SILENT),
        ("GET reply-skip", MISSING),
    ]);
}

#[test]
fn skip_silences_an_error() {
    for line in [
        "NOPE",
        "GET",
        "CLIENT NOPE",
        "CLIENT REPLY maybe",
        "CLIENT REPLY",
    ] {
        check(&[
            ("CLIENT REPLY SKIP", SILENT),
            (line, SILENT),
            ("PING", PONG),
        ]);
    }
}

#[test]
fn skip_twice_silences_one_command_after_the_last() {
    let skip = "CLIENT REPLY SKIP";
    check_pipeline(&[skip, skip, "ECHO a", "ECHO b"], b"$1\r\nb\r\n");
    check_pipeline(&[skip, skip, skip, "ECHO a", "ECHO b"], b"$1\r\nb\r\n");
}

#[test]
fn skip_then_on_or_off() {
    let skip = "CLIENT REPLY SKIP";
    check_pipeline(&[skip, "CLIENT REPLY ON", "ECHO a"], b"+OK\r\n$1\r\na\r\n");
    let lines = [
        skip,
        "CLIENT REPLY OFF",
        "ECHO a",
        "CLIENT REPLY ON",
        "ECHO b",
    ];
    check_pipeline(&lines, b"+OK\r\n$1\r\nb\r\n");
}

#[test]
fn skip_changes_nothing_after_off() {
    let (off, skip) = ("CLIENT REPLY OFF", "CLIENT REPLY SKIP");
    let lines = [
        off,
        skip,
        "ECHO a",
        "ECHO b",
        "ECHO c",
        "CLIENT REPLY ON",
        "ECHO d",
    ];
    check_pipeline(&lines, b"+OK\r\n$1\r\nd\r\n");
}

#[test]
fn pipelines_keep_the_replies_before_and_after() {
    let lines = [
        "ECHO a",
        "CLIENT REPLY SKIP",
        "ECHO b",
        "ECHO c",
        "CLIENT REPLY OFF",
        "ECHO d",
        "CLIENT REPLY ON",
        "ECHO e",
    ];
    check_pipeline(&lines, b"$1\r\na\r\n$1\r\nc\r\n+OK\r\n$1\r\ne\r\n");
}

#[test]
fn an_empty_request_uses_up_skip() {
    for empty in ["\r\n", "*0\r\n", "*-1\r\n"] {
        on_connection(|connection| {
            let lines = [
                pipeline(&["CLIENT REPLY SKIP"]),
                empty.into(),
                pipeline(&["PING"]),
            ];
            exchange(connection, &lines.concat(), PONG);
        });
    }
}

#[test]
fn wrong_arguments() {
    check(&[
        ("CLIENT REPLY", ARGUMENTS),
        ("CLIENT REPLY ON ON", ARGUMENTS),
        ("CLIENT REPLY maybe", SYNTAX),
        ("CLIENT REPLY ", SYNTAX),
        ("PING", PONG),
    ]);
}

#[test]
fn a_transaction_refuses_it() {
    for value in ["ON", "OFF", "SKIP", "maybe"] {
        check(&[
            ("MULTI", OK),
            ("PING", QUEUED),
            (&format!("CLIENT REPLY {value}"), NOT_IN_MULTI),
            ("PING", QUEUED),
            ("EXEC", ABORTED),
            ("PING", PONG),
        ]);
    }
    check(&[
        ("MULTI", OK),
        ("CLIENT REPLY", ARGUMENTS),
        ("EXEC", ABORTED),
    ]);
}

#[test]
fn a_transaction_without_replies() {
    check(&[
        ("CLIENT REPLY OFF", SILENT),
        ("MULTI", SILENT),
        ("SET reply-multi value", SILENT),
        ("CLIENT REPLY ON", SILENT),
        ("EXEC", SILENT),
        ("MULTI", SILENT),
        ("SET reply-multi other", SILENT),
        ("EXEC", SILENT),
        ("CLIENT REPLY ON", OK),
        ("GET reply-multi", b"$5\r\nother\r\n"),
    ]);
}

#[test]
fn skip_before_a_transaction() {
    check(&[
        ("CLIENT REPLY SKIP", SILENT),
        ("MULTI", SILENT),
        ("PING", QUEUED),
        ("EXEC", b"*1\r\n+PONG\r\n"),
    ]);
}

#[test]
fn a_script_may_not_call_it() {
    on_connection(|connection| {
        let script = b"return redis.pcall('client', 'reply', 'off')";
        exchange(
            connection,
            &request(&[b"EVAL", script, b"0"]),
            NOT_IN_SCRIPTS,
        );
        run(connection, "CLIENT REPLY SKIP", SILENT);
        exchange(connection, &request(&[b"EVAL", b"return 1", b"0"]), SILENT);
        exchange(
            connection,
            &request(&[b"EVAL", b"return 2", b"0"]),
            b":2\r\n",
        );
    });
}

#[test]
fn long_replies_are_left_out() {
    on_connection(|connection| {
        set(connection, b"reply-long", &[b'x'; 100_000]);
        let mget = ["MGET", &" reply-long".repeat(40)].concat();
        run(connection, "CLIENT REPLY SKIP", SILENT);
        run(connection, &mget, SILENT);
        run(connection, "CLIENT REPLY OFF", SILENT);
        run(connection, &mget, SILENT);
        run(connection, "CLIENT REPLY ON", OK);
    });
}

#[test]
fn messages_arrive_with_resp2() {
    on_connections(2, |connections| {
        let [listener, sender] = connections else {
            unreachable!()
        };
        run(listener, "CLIENT REPLY OFF", SILENT);
        run(
            listener,
            "SUBSCRIBE reply-2",
            &push('*', &["subscribe", "reply-2", ":1"]),
        );
        run(sender, "PUBLISH reply-2 text", b":1\r\n");
        listener.expect_reply(&push('*', &["message", "reply-2", "text"]));
        run(listener, "CLIENT REPLY ON", SILENT);
        run(listener, "PING", SILENT);
        let left = push('*', &["unsubscribe", "reply-2", ":0"]);
        run(listener, "UNSUBSCRIBE reply-2", &left);
        run(listener, "PING", SILENT);
        run(
            listener,
            "UNSUBSCRIBE",
            b"*3\r\n$11\r\nunsubscribe\r\n$-1\r\n:0\r\n",
        );
        run(listener, "SUBSCRIBE", SILENT);
        run(listener, "CLIENT REPLY ON", OK);
    });
}

#[test]
fn messages_arrive_with_resp3() {
    on_connections(2, |connections| {
        let [listener, sender] = connections else {
            unreachable!()
        };
        hello_3(listener);
        run(
            listener,
            "SUBSCRIBE reply-3",
            &push('>', &["subscribe", "reply-3", ":1"]),
        );
        run(listener, "CLIENT REPLY OFF", SILENT);
        run(sender, "PUBLISH reply-3 text", b":1\r\n");
        listener.expect_reply(&push('>', &["message", "reply-3", "text"]));
        let own = push('>', &["message", "reply-3", "own"]);
        run(listener, "PUBLISH reply-3 own", &own);
        run(
            listener,
            "PSUBSCRIBE reply-3*",
            &push('>', &["psubscribe", "reply-3*", ":2"]),
        );
        run(
            listener,
            "PUNSUBSCRIBE reply-3*",
            &push('>', &["punsubscribe", "reply-3*", ":1"]),
        );
        run(listener, "CLIENT REPLY ON", OK);
        run(listener, "PING", PONG);
    });
}

#[test]
fn skip_shows_what_subscribe_pushes() {
    check(&[
        ("CLIENT REPLY SKIP", SILENT),
        (
            "SUBSCRIBE reply-s",
            &push('*', &["subscribe", "reply-s", ":1"]),
        ),
        ("PING", b"*2\r\n$4\r\npong\r\n$0\r\n\r\n"),
    ]);
}

#[test]
fn subscribe_in_a_transaction_without_replies() {
    check(&[
        ("CLIENT REPLY OFF", SILENT),
        ("MULTI", SILENT),
        ("SUBSCRIBE reply-m", SILENT),
        ("ECHO text", SILENT),
        ("SUBSCRIBE reply-n", SILENT),
        (
            "EXEC",
            &[
                push('*', &["subscribe", "reply-m", ":1"]),
                push('*', &["subscribe", "reply-n", ":2"]),
            ]
            .concat(),
        ),
        ("PING", SILENT),
        ("RESET", b"+RESET\r\n"),
    ]);
}

#[test]
fn a_blocked_command_leaves_out_its_reply() {
    for (value, list) in [("OFF", "reply-blocked-off"), ("SKIP", "reply-blocked-skip")] {
        on_connections(2, |connections| {
            let [waiter, sender] = connections else {
                unreachable!()
            };
            run(waiter, &format!("CLIENT SETNAME {list}"), OK);
            run(waiter, &format!("CLIENT REPLY {value}"), SILENT);
            run(waiter, &format!("BLPOP {list} 0"), SILENT);
            wait_until_blocked(sender, list);
            run(sender, &format!("RPUSH {list} a b"), b":2\r\n");
            if value == "OFF" {
                run(waiter, "CLIENT REPLY ON", OK);
            }
            run(waiter, &format!("LLEN {list}"), b":1\r\n");
        });
    }
}

#[test]
fn a_blocked_command_that_runs_out_of_time_uses_up_skip() {
    check(&[
        ("CLIENT REPLY SKIP", SILENT),
        ("BLPOP reply-timeout 0.01", SILENT),
        ("PING", PONG),
        ("CLIENT REPLY SKIP", SILENT),
        ("WAIT 5 10", SILENT),
        ("PING", PONG),
    ]);
}

#[test]
fn reset_ends_off_but_not_skip() {
    check(&[
        ("CLIENT REPLY OFF", SILENT),
        ("RESET", b"+RESET\r\n"),
        ("PING", PONG),
        ("CLIENT REPLY SKIP", SILENT),
        ("RESET", SILENT),
        ("PING", PONG),
    ]);
}

#[test]
fn hello_changes_the_protocol_without_a_reply() {
    check(&[
        ("CLIENT REPLY OFF", SILENT),
        ("HELLO 3", SILENT),
        ("CLIENT REPLY ON", OK),
        ("GET reply-none", b"_\r\n"),
        ("CLIENT REPLY SKIP", SILENT),
        ("HELLO 2", SILENT),
        ("GET reply-none", MISSING),
    ]);
}

#[test]
fn quit_and_bad_requests_close_without_a_reply() {
    for value in ["OFF", "SKIP"] {
        for last in ["*1\r\n$4\r\nQUIT\r\n", "*1\r\nxx\r\n", "*a\r\n"] {
            until_closed(|connection| {
                run(connection, "PING", PONG);
                let first = pipeline(&["ECHO a", &format!("CLIENT REPLY {value}")]);
                exchange(
                    connection,
                    &[&first, last.as_bytes()].concat(),
                    b"$1\r\na\r\n",
                );
            });
        }
    }
}

#[test]
fn a_monitor_misses_the_lines_while_replies_are_off() {
    let server = start_server_with(&[], &[]);
    let (mut monitor, mut other) = (server.connect("monitor: "), server.connect("other: "));
    run(&mut monitor, "CLIENT REPLY OFF", SILENT);
    run(&mut monitor, "MONITOR", SILENT);
    run(&mut other, "ECHO first", b"$5\r\nfirst\r\n");
    run(&mut monitor, "CLIENT REPLY ON", OK);
    expect_line_of_monitor(&mut monitor, "\"CLIENT\" \"REPLY\" \"ON\"");
    run(&mut other, "ECHO second", b"$6\r\nsecond\r\n");
    expect_line_of_monitor(&mut monitor, "\"ECHO\" \"second\"");
    run(&mut monitor, "CLIENT REPLY SKIP", SILENT);
    expect_line_of_monitor(&mut monitor, "\"CLIENT\" \"REPLY\" \"SKIP\"");
    run(&mut monitor, "PING", SILENT);
    run(&mut monitor, "ECHO third", b"$5\r\nthird\r\n");
    expect_line_of_monitor(&mut monitor, "\"ECHO\" \"third\"");
}

#[test]
fn before_a_login_it_is_refused() {
    let server = start_server_with(&[], &[("PASSWORD", "secret")]);
    let connection = &mut server.connect("");
    run(connection, "CLIENT REPLY OFF", NO_AUTH);
    run(connection, "CLIENT REPLY SKIP", NO_AUTH);
    run(connection, "PING", NO_AUTH);
    run(connection, "AUTH secret", OK);
    run(connection, "CLIENT REPLY OFF", SILENT);
    run(connection, "AUTH wrong", SILENT);
    run(connection, "CLIENT REPLY ON", OK);
}

#[test]
fn one_client_does_not_silence_another() {
    let (mut silent, mut other) = (connect("silent: "), connect("other: "));
    run(&mut silent, "CLIENT REPLY OFF", SILENT);
    run(&mut other, "PING", PONG);
    run(&mut silent, "SET reply-other value", SILENT);
    run(&mut silent, "CLIENT REPLY ON", OK);
    run(&mut other, "GET reply-other", b"$5\r\nvalue\r\n");
}
