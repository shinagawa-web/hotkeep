use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, on_connection, request, run, start_server, start_server_with};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const EMPTY: &[u8] = b"*0\r\n";
const ZERO: &[u8] = b":0\r\n";
const NO_TYPE: &[u8] =
    b"-ERR type should be one of the following: slow, large-request, large-reply\r\n";
const DEBUG: &[&str] = &["--enable-debug-command", "yes"];

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    line.truncate(line.len() - 2);
    String::from_utf8(line).unwrap()
}

fn read_reply(connection: &mut Connection) -> Vec<String> {
    let line = read_line(connection);
    let length = line[1..].parse::<usize>().unwrap_or(0);
    match line.as_bytes()[0] {
        b'$' | b'=' if line != "$-1" => {
            let mut text = connection.receive_exactly(length + 2);
            text.truncate(length);
            vec![String::from_utf8(text).unwrap()]
        }
        b'*' | b'~' | b'>' | b'%' => {
            let double = if line.starts_with('%') { 2 } else { 1 };
            let mut reply = vec![line];
            for _ in 0..length * double {
                reply.extend(read_reply(connection));
            }
            reply
        }
        _ => vec![line],
    }
}

fn ask(connection: &mut Connection, line: &str) -> Vec<String> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    read_reply(connection)
}

fn number(text: &str) -> u64 {
    let digits = text.strip_prefix(':').expect(text);
    digits.parse().expect(text)
}

fn expect_error(connection: &mut Connection, line: &str, error: &str) {
    run(connection, line, format!("-ERR {error}\r\n").as_bytes());
}

fn expect_wrong_number(connection: &mut Connection, line: &str, command: &str) {
    let error = format!("wrong number of arguments for '{command}' command");
    expect_error(connection, line, &error);
}

fn expect_entry(entry: &[String], arguments: &[&str], name: &str) {
    assert_eq!(entry[0], "*6");
    for value in &entry[1..4] {
        number(value);
    }
    assert_eq!(entry[4], format!("*{}", arguments.len()));
    let (shown, client) = entry[5..].split_at(arguments.len());
    assert_eq!(shown, arguments);
    assert!(client[0].starts_with("127.0.0.1:"), "{client:?}");
    assert_eq!(client[1..], [name]);
}

fn expect_watched(connection: &mut Connection, database: usize, command: &str) {
    let line = read_line(connection);
    let (time, rest) = line.split_once(" [").expect(&line);
    let (seconds, micros) = time.split_once('.').expect(&line);
    assert!(seconds.starts_with('+') && micros.len() == 6, "{line}");
    let (client, shown) = rest.split_once("] ").expect(&line);
    let start = format!("{database} 127.0.0.1:");
    assert!(client.starts_with(&start), "{line}");
    assert_eq!(shown, command);
}

#[test]
fn slow_commands_are_logged() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "CLIENT SETNAME tester", OK);
    run(&mut connection, "CONFIG SET slowlog-log-slower-than 0", OK);
    run(&mut connection, "SLOWLOG RESET", OK);
    run(&mut connection, "SET key value", OK);
    let reply = ask(&mut connection, "SLOWLOG GET 1");
    assert_eq!(reply[0], "*1");
    expect_entry(&reply[1..], &["SET", "key", "value"], "tester");
    let all = ask(&mut connection, "SLOWLOG GET -1");
    assert_eq!(all[0], "*3");
    let newest = number(&all[2]);
    assert_eq!(number(&reply[2]) + 1, newest);
    run(&mut connection, "SLOWLOG GET 0", EMPTY);
}

#[test]
fn the_slow_log_is_empty_after_reset() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "CONFIG SET slowlog-log-slower-than 0", OK);
    run(&mut connection, "PING", b"+PONG\r\n");
    run(&mut connection, "SLOWLOG LEN", b":2\r\n");
    run(&mut connection, "CONFIG SET slowlog-log-slower-than -1", OK);
    run(&mut connection, "SLOWLOG RESET", OK);
    run(&mut connection, "PING", b"+PONG\r\n");
    run(&mut connection, "SLOWLOG LEN", ZERO);
    run(&mut connection, "SLOWLOG GET", EMPTY);
}

#[test]
fn the_slow_log_has_a_limit() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "CONFIG SET slowlog-max-len 2", OK);
    run(&mut connection, "CONFIG SET slowlog-log-slower-than 0", OK);
    for _ in 0..5 {
        run(&mut connection, "PING", b"+PONG\r\n");
    }
    run(&mut connection, "SLOWLOG LEN", b":2\r\n");
}

#[test]
fn the_slow_log_hides_passwords() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "CONFIG SET slowlog-log-slower-than 0", OK);
    run(&mut connection, "AUTH default secret", OK);
    run(&mut connection, "CONFIG SET requirepass secret", OK);
    let reply = ask(&mut connection, "SLOWLOG GET 2");
    assert!(!reply.iter().any(|text| text == "secret"), "{reply:?}");
    let hidden = reply.iter().filter(|text| *text == "(redacted)").count();
    assert_eq!(hidden, 3);
}

#[test]
fn slow_log_settings_and_errors() {
    let server = start_server();
    let mut connection = server.connect("");
    let reply = ask(&mut connection, "CONFIG GET slowlog-log-slower-than");
    assert_eq!(reply, ["*2", "slowlog-log-slower-than", "10000"]);
    let failed = "CONFIG SET failed (possibly related to argument 'slowlog-log-slower-than') - ";
    let error = format!("{failed}argument must be between -1 and 9223372036854775807 inclusive");
    let line = "CONFIG SET slowlog-log-slower-than -2";
    expect_error(&mut connection, line, &error);
    let error = "count should be greater than or equal to -1";
    expect_error(&mut connection, "SLOWLOG GET -2", error);
    expect_error(&mut connection, "SLOWLOG GET x", error);
    let error = "unknown subcommand 'NOPE'. Try SLOWLOG HELP.";
    expect_error(&mut connection, "SLOWLOG NOPE", error);
    expect_wrong_number(&mut connection, "SLOWLOG", "slowlog");
    expect_wrong_number(&mut connection, "SLOWLOG LEN x", "slowlog|len");
}

#[test]
fn large_requests_and_replies_are_logged() {
    let server = start_server();
    let mut connection = server.connect("");
    let value = "x".repeat(200);
    for kind in ["request", "reply"] {
        let line = format!("CONFIG SET commandlog-{kind}-larger-than 150");
        run(&mut connection, &line, OK);
    }
    run(&mut connection, &format!("SET key {value}"), OK);
    ask(&mut connection, "GET key");
    run(&mut connection, "COMMANDLOG LEN large-request", b":1\r\n");
    run(&mut connection, "COMMANDLOG LEN large-reply", b":1\r\n");
    let reply = ask(&mut connection, "COMMANDLOG GET -1 large-reply");
    assert_eq!(reply[0], "*1");
    assert_eq!(reply[4], ":208");
    expect_entry(&reply[1..], &["GET", "key"], "");
    run(&mut connection, "COMMANDLOG RESET large-request", OK);
    run(&mut connection, "COMMANDLOG LEN large-request", ZERO);
}

#[test]
fn a_large_reply_in_a_transaction_is_logged() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "SETRANGE key 1100000 x", b":1100001\r\n");
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "GETRANGE key 0 -1", QUEUED);
    ask(&mut connection, "EXEC");
    let reply = ask(&mut connection, "COMMANDLOG GET -1 large-reply");
    assert!(reply.iter().any(|text| text == "GETRANGE"), "{reply:?}");
}

#[test]
fn the_command_log_shares_slow_commands_with_the_slow_log() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "CONFIG SET slowlog-log-slower-than 0", OK);
    run(&mut connection, "COMMANDLOG LEN slow", b":1\r\n");
    run(&mut connection, "SLOWLOG LEN", b":2\r\n");
    run(&mut connection, "COMMANDLOG LEN nope", NO_TYPE);
    run(&mut connection, "COMMANDLOG RESET nope", NO_TYPE);
    expect_wrong_number(&mut connection, "COMMANDLOG LEN", "commandlog|len");
    expect_wrong_number(&mut connection, "COMMANDLOG GET -1", "commandlog|get");
}

#[test]
fn latency_without_spikes() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "LATENCY LATEST", EMPTY);
    run(&mut connection, "LATENCY HISTORY command", EMPTY);
    run(&mut connection, "LATENCY RESET", ZERO);
    run(&mut connection, "LATENCY RESET command", ZERO);
    let doctor = ask(&mut connection, "LATENCY DOCTOR");
    assert!(doctor.len() == 1 && !doctor[0].is_empty(), "{doctor:?}");
    expect_wrong_number(&mut connection, "LATENCY HISTORY", "latency|history");
    let error = "unknown subcommand 'NOPE'. Try LATENCY HELP.";
    expect_error(&mut connection, "LATENCY NOPE", error);
}

#[test]
fn latency_after_a_slow_command() {
    let server = start_server_with(DEBUG, &[]);
    let mut connection = server.connect("");
    run(
        &mut connection,
        "CONFIG SET latency-monitor-threshold 20",
        OK,
    );
    run(&mut connection, "DEBUG SLEEP 0.05", OK);
    let latest = ask(&mut connection, "LATENCY LATEST");
    assert_eq!(latest[..3], ["*1", "*6", "command"]);
    assert!(number(&latest[4]) >= 50, "{latest:?}");
    assert_eq!(latest[4], latest[5]);
    let history = ask(&mut connection, "LATENCY HISTORY command");
    assert_eq!(history, ["*1", "*2", &latest[3], &latest[4]]);
    run(&mut connection, "LATENCY RESET command", b":1\r\n");
    run(&mut connection, "LATENCY LATEST", EMPTY);
}

#[test]
fn latency_histogram_of_named_commands() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "SET key value", OK);
    let reply = ask(&mut connection, "LATENCY HISTOGRAM set nope");
    assert_eq!(reply[..5], ["*2", "set", "*4", "calls", ":1"]);
    assert_eq!(reply[5..7], ["histogram_usec", "*2"]);
    number(&reply[7]);
    assert_eq!(reply[8..], [":1"]);
    run(&mut connection, "LATENCY HISTOGRAM nope", EMPTY);
}

#[test]
fn monitor_shows_commands_of_others() {
    let server = start_server();
    let [mut monitor, mut other] = ["monitor: ", "other: "].map(|name| server.connect(name));
    run(&mut monitor, "MONITOR", OK);
    run(&mut other, "set key a\"b\\c\n", OK);
    expect_watched(&mut monitor, 0, r#""set" "key" "a\"b\\c\n""#);
    run(&mut other, "SELECT 2", OK);
    expect_watched(&mut monitor, 2, r#""SELECT" "2""#);
    run(&mut other, "GET key", b"$-1\r\n");
    expect_watched(&mut monitor, 2, r#""GET" "key""#);
}

#[test]
fn monitor_leaves_out_settings_and_wrong_commands() {
    let server = start_server();
    let [mut monitor, mut other] = ["monitor: ", "other: "].map(|name| server.connect(name));
    run(&mut monitor, "MONITOR", OK);
    ask(&mut other, "CONFIG GET port");
    ask(&mut other, "SLOWLOG LEN");
    ask(&mut other, "NOPE x");
    ask(&mut other, "GET");
    run(&mut other, "PING", b"+PONG\r\n");
    expect_watched(&mut monitor, 0, r#""PING""#);
}

#[test]
fn monitor_hides_passwords() {
    let server = start_server();
    let [mut monitor, mut other] = ["monitor: ", "other: "].map(|name| server.connect(name));
    run(&mut monitor, "MONITOR", OK);
    ask(&mut other, "AUTH secret");
    expect_watched(&mut monitor, 0, r#""AUTH" "(redacted)""#);
    run(&mut other, "AUTH default secret", OK);
    expect_watched(&mut monitor, 0, r#""AUTH" "(redacted)" "(redacted)""#);
    ask(&mut other, "HELLO 2 AUTH default secret");
    let shown = r#""HELLO" "2" "AUTH" "(redacted)" "(redacted)""#;
    expect_watched(&mut monitor, 0, shown);
    run(&mut other, "CONFIG SET requirepass secret", OK);
    monitor.expect_nothing_more();
}

#[test]
fn monitor_shows_queued_commands_at_exec() {
    let server = start_server();
    let [mut monitor, mut other] = ["monitor: ", "other: "].map(|name| server.connect(name));
    run(&mut monitor, "MONITOR", OK);
    run(&mut other, "MULTI", OK);
    expect_watched(&mut monitor, 0, r#""MULTI""#);
    run(&mut other, "SET key value", QUEUED);
    monitor.expect_nothing_more();
    run(&mut other, "EXEC", b"*1\r\n+OK\r\n");
    expect_watched(&mut monitor, 0, r#""SET" "key" "value""#);
    expect_watched(&mut monitor, 0, r#""EXEC""#);
}

#[test]
fn a_monitoring_client_cannot_read_keys_until_reset() {
    let server = start_server();
    let [mut monitor, mut other] = ["monitor: ", "other: "].map(|name| server.connect(name));
    run(&mut monitor, "MONITOR", OK);
    let error = "Replica can't interact with the keyspace";
    expect_error(&mut monitor, "GET key", error);
    run(&mut monitor, "PING", b"+PONG\r\n");
    expect_watched(&mut monitor, 0, r#""PING""#);
    run(&mut monitor, "RESET", b"+RESET\r\n");
    run(&mut other, "PING", b"+PONG\r\n");
    monitor.expect_nothing_more();
    run(&mut monitor, "GET key", b"$-1\r\n");
}

#[test]
fn monitor_is_refused_inside_multi() {
    let server = start_server();
    let mut connection = server.connect("");
    expect_wrong_number(&mut connection, "MONITOR x", "monitor");
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "MONITOR", QUEUED);
    let reply = b"*1\r\n-ERR MONITOR isn't allowed for DENY BLOCKING client\r\n";
    run(&mut connection, "EXEC", reply);
}

#[test]
fn shutdown_closes_every_connection() {
    let server = start_server();
    let [mut first, mut second] = ["first: ", "second: "].map(|name| server.connect(name));
    run(&mut second, "SET key value", OK);
    first.send(&request(&[b"SHUTDOWN", b"NOSAVE"]));
    for connection in [&mut first, &mut second] {
        let end = connection.receive_for(Duration::from_secs(10));
        assert_eq!(end, (Vec::new(), true));
    }
    server.start_again();
    run(&mut server.connect("again: "), "GET key", b"$-1\r\n");
}

#[test]
fn refused_shutdowns() {
    let server = start_server();
    let mut connection = server.connect("");
    expect_error(&mut connection, "SHUTDOWN x", "syntax error");
    expect_error(&mut connection, "SHUTDOWN NOSAVE SAVE", "syntax error");
    expect_error(
        &mut connection,
        "SHUTDOWN ABORT",
        "No shutdown in progress.",
    );
    run(&mut connection, "MULTI", OK);
    let error = "Command 'shutdown' not allowed inside a transaction";
    expect_error(&mut connection, "SHUTDOWN NOSAVE", error);
    let reply = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
    run(&mut connection, "EXEC", reply);
    run(&mut connection, "PING", b"+PONG\r\n");
}

#[test]
fn lolwut_ends_with_the_version() {
    on_connection(|connection| {
        for line in ["LOLWUT", "LOLWUT VERSION 5 1 1 1", "LOLWUT VERSION 1"] {
            let reply = ask(connection, line);
            assert_eq!(reply.len(), 1);
            let last = reply[0].trim_end().lines().last().unwrap();
            assert!(last.contains("ver"), "{last}");
        }
        let error = "value is not an integer or out of range";
        expect_error(connection, "LOLWUT VERSION x", error);
    });
}

#[test]
fn debug_is_off_unless_allowed() {
    on_connection(|connection| {
        let reply = ask(connection, "DEBUG SLEEP 0");
        assert!(reply[0].starts_with("-ERR DEBUG command not allowed."));
        expect_wrong_number(connection, "DEBUG", "debug");
    });
}

#[test]
fn debug_sleep_holds_up_everyone() {
    let server = start_server_with(DEBUG, &[]);
    let [mut sleeper, mut other] = ["sleeper: ", "other: "].map(|name| server.connect(name));
    let start = Instant::now();
    run(&mut sleeper, "DEBUG SLEEP 0", OK);
    sleeper.send(&request(&[b"DEBUG", b"SLEEP", b"0.3"]));
    loop {
        let sent = Instant::now();
        run(&mut other, "PING", b"+PONG\r\n");
        if sent.elapsed() >= Duration::from_millis(200) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "nobody was held up"
        );
    }
    assert!(start.elapsed() >= Duration::from_millis(300));
    sleeper.expect_reply(OK);
}

#[test]
fn debug_commands_of_client_test_suites() {
    let server = start_server_with(DEBUG, &[]);
    let mut connection = server.connect("");
    run(&mut connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    run(&mut connection, "SET key value PX 250", OK);
    sleep(Duration::from_millis(300));
    run(&mut connection, "DBSIZE", b":1\r\n");
    run(&mut connection, "GET key", b"$-1\r\n");
    run(&mut connection, "DEBUG SET-ACTIVE-EXPIRE 1", OK);
    run(&mut connection, "DEBUG POPULATE 3 many 5", OK);
    run(&mut connection, "GET many:2", b"$5\r\nvalue\r\n");
    run(&mut connection, "DBSIZE", b":3\r\n");
    expect_error(&mut connection, "DEBUG OBJECT none", "no such key");
    let reply = ask(&mut connection, "DEBUG OBJECT many:0");
    assert!(reply[0].contains(" encoding:"), "{reply:?}");
}

#[test]
fn debug_protocol_in_resp2_and_resp3() {
    let server = start_server_with(DEBUG, &[]);
    let mut connection = server.connect("");
    let big = "1234567999999999999999999999999999999";
    let kinds = ["double", "null", "true", "set", "map", "bignum"];
    let old = [
        "$5\r\n3.141\r\n".into(),
        "$-1\r\n".into(),
        ":1\r\n".into(),
        "*3\r\n:0\r\n:1\r\n:2\r\n".into(),
        "*6\r\n:0\r\n:0\r\n:1\r\n:1\r\n:2\r\n:0\r\n".into(),
        format!("$37\r\n{big}\r\n"),
    ];
    let new = [
        ",3.141\r\n".into(),
        "_\r\n".into(),
        "#t\r\n".into(),
        "~3\r\n:0\r\n:1\r\n:2\r\n".into(),
        "%3\r\n:0\r\n#f\r\n:1\r\n#t\r\n:2\r\n#f\r\n".into(),
        format!("({big}\r\n"),
    ];
    for (version, replies) in [("2", old), ("3", new)] {
        ask(&mut connection, &format!("HELLO {version}"));
        for (kind, reply) in kinds.iter().zip(&replies) {
            let line = format!("DEBUG PROTOCOL {kind}");
            run(&mut connection, &line, reply.as_bytes());
        }
    }
}

#[test]
fn role_and_wait_without_replicas() {
    on_connection(|connection| {
        let role = ask(connection, "ROLE");
        assert_eq!(role[..2], ["*3", "master"]);
        number(&role[2]);
        assert_eq!(role[3..], ["*0"]);
        expect_wrong_number(connection, "ROLE x", "role");
        run(connection, "WAIT 0 0", ZERO);
        run(connection, "WAIT 1 10", ZERO);
        expect_error(connection, "WAIT 0 -1", "timeout is negative");
        let error = "timeout is not an integer or out of range";
        expect_error(connection, "WAIT 0 x", error);
        expect_wrong_number(connection, "WAIT 0", "wait");
        run(connection, "MULTI", OK);
        run(connection, "WAIT 1 0", QUEUED);
        run(connection, "EXEC", b"*1\r\n:0\r\n");
    });
}

#[test]
fn waitaof_without_an_append_only_file() {
    on_connection(|connection| {
        run(connection, "WAITAOF 0 0 0", b"*2\r\n:0\r\n:0\r\n");
        run(connection, "WAITAOF 0 1 10", b"*2\r\n:0\r\n:0\r\n");
        let error = "WAITAOF cannot be used when numlocal is set but appendonly is disabled.";
        expect_error(connection, "WAITAOF 1 0 0", error);
        let error = "value is out of range, value must between 0 and 1";
        expect_error(connection, "WAITAOF 2 0 0", error);
        expect_wrong_number(connection, "WAITAOF 0 0", "waitaof");
    });
}

#[test]
fn module_list_has_four_values_for_each_module() {
    on_connection(|connection| {
        let reply = ask(connection, "MODULE LIST");
        assert!(reply[0].starts_with('*'), "{reply:?}");
        if reply[0] != "*0" {
            assert_eq!(reply[1..3], ["*8", "name"]);
            assert_eq!([&reply[4], &reply[6], &reply[8]], ["ver", "path", "args"]);
        }
        expect_wrong_number(connection, "MODULE LIST x", "module|list");
        let error = "unknown subcommand 'NOPE'. Try MODULE HELP.";
        expect_error(connection, "MODULE NOPE", error);
    });
}

#[test]
fn hot_keys_are_not_collected_by_default() {
    on_connection(|connection| {
        run(connection, "HOTKEYS GET", EMPTY);
        run(connection, "HOTKEYS RESET", OK);
        expect_wrong_number(connection, "HOTKEYS GET x", "hotkeys|get");
        let error = "unknown subcommand 'NOPE'. Try HOTKEYS HELP.";
        expect_error(connection, "HOTKEYS NOPE", error);
        assert!(ask(connection, "HOTKEYS HELP").len() > 1);
    });
}

#[test]
fn hot_keys_of_the_last_second() {
    let server = start_server();
    let mut connection = server.connect("");
    let line = "CONFIG SET hotkeys-top-k 5 hotkeys-sampling-percentage 100";
    run(&mut connection, line, OK);
    let deadline = Instant::now() + Duration::from_secs(10);
    let reply = loop {
        run(&mut connection, "GET hot", b"$-1\r\n");
        let reply = ask(&mut connection, "HOTKEYS GET");
        if reply[0] != "*0" {
            break reply;
        }
        assert!(Instant::now() < deadline, "no hot key was reported");
        sleep(Duration::from_millis(20));
    };
    assert_eq!(reply[..6], ["*1", "*6", "key", "hot", "db", ":0"]);
    assert_eq!(reply[6], "qps");
    assert!(number(&reply[7]) > 0);
}
