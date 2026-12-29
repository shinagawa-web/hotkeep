use support::{Connection, OK, OwnServer, request, run, start_server, start_server_with};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const LIBRARY: &str = "#!lua name=library
redis.register_function('store', function(keys, arguments)
    return redis.call('set', keys[1], arguments[1])
end)";

struct Watched {
    _server: OwnServer,
    monitor: Connection,
    other: Connection,
    reader: Connection,
}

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
        b'$' if line != "$-1" => {
            let mut text = connection.receive_exactly(length + 2);
            text.truncate(length);
            vec![String::from_utf8(text).unwrap()]
        }
        b'*' => {
            let mut reply = vec![line];
            for _ in 0..length {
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

fn watch(server: OwnServer) -> Watched {
    let [mut monitor, other, mut reader] =
        ["monitor: ", "other: ", "reader: "].map(|name| server.connect(name));
    run(&mut monitor, "MONITOR", OK);
    run(&mut reader, "CONFIG SET slowlog-log-slower-than 0", OK);
    run(&mut reader, "SLOWLOG RESET", OK);
    Watched {
        _server: server,
        monitor,
        other,
        reader,
    }
}

fn start_watched() -> Watched {
    watch(start_server())
}

impl Watched {
    fn ask(&mut self, line: &str) -> Vec<String> {
        ask(&mut self.other, line)
    }

    fn eval(&mut self, script: &str) -> Vec<String> {
        let words = ["EVAL", script, "0"].map(str::as_bytes);
        self.other.send(&request(&words));
        read_reply(&mut self.other)
    }

    fn load_library(&mut self) {
        let words = ["FUNCTION", "LOAD", LIBRARY].map(str::as_bytes);
        self.reader.send(&request(&words));
        assert_eq!(read_reply(&mut self.reader), ["library"]);
        self.monitored();
        run(&mut self.reader, "SLOWLOG RESET", OK);
    }

    fn monitored(&mut self) -> Vec<String> {
        ask(&mut self.reader, "ECHO end");
        let mut lines = Vec::new();
        loop {
            let line = read_line(&mut self.monitor);
            let (_, shown) = line.split_once(' ').unwrap();
            let (client, command) = shown.split_once("] ").unwrap();
            if command == r#""ECHO" "end""# {
                return lines;
            }
            match client.split_once(" 127.0.0.1:") {
                Some((database, _)) => lines.push(format!("{database}] {command}")),
                None => lines.push(shown.to_string()),
            }
        }
    }

    fn logged(&mut self) -> Vec<String> {
        let reply = ask(&mut self.reader, "SLOWLOG GET -1");
        let mut rest = &reply[1..];
        let mut commands = Vec::new();
        while !rest.is_empty() {
            let count: usize = rest[4][1..].parse().unwrap();
            commands.push(rest[5..5 + count].join(" "));
            rest = &rest[5 + count + 2..];
        }
        commands.reverse();
        commands.retain(|command| command != "SLOWLOG RESET");
        commands
    }

    fn wait_and_wake(&mut self, line: &str, wake: &str) {
        println!("{line}");
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        self.other.send(&request(&words));
        loop {
            let reply = ask(&mut self.reader, "INFO clients");
            if reply[0].contains("blocked_clients:1\r\n") {
                break;
            }
        }
        run(&mut self.reader, "SLOWLOG RESET", OK);
        ask(&mut self.reader, wake);
        read_reply(&mut self.other);
        assert_eq!(self.logged(), [wake, line]);
    }
}

#[test]
fn monitor_shows_commands_of_scripts_after_the_script() {
    let mut watched = start_watched();
    watched.eval("redis.call('set', 'foo', 'bar') return redis.pcall('GeT', 'foo')");
    let expected = [
        r#"[0] "EVAL" "redis.call('set', 'foo', 'bar') return redis.pcall('GeT', 'foo')" "0""#,
        r#"[0 lua] "set" "foo" "bar""#,
        r#"[0 lua] "GeT" "foo""#,
    ];
    assert_eq!(watched.monitored(), expected);
}

#[test]
fn monitor_shows_commands_of_functions() {
    let mut watched = start_watched();
    watched.load_library();
    assert_eq!(watched.ask("FCALL store 1 foo bar"), ["+OK"]);
    let expected = [
        r#"[0] "FCALL" "store" "1" "foo" "bar""#,
        r#"[0 lua] "set" "foo" "bar""#,
    ];
    assert_eq!(watched.monitored(), expected);
}

#[test]
fn monitor_shows_the_database_a_script_selects() {
    let mut watched = start_watched();
    watched.eval("redis.call('select', 3) return redis.call('set', 'foo', 12)");
    let expected = [r#"[3 lua] "select" "3""#, r#"[3 lua] "set" "foo" "12""#];
    assert_eq!(watched.monitored()[1..], expected);
}

#[test]
fn monitor_shows_failed_but_not_wrong_commands_of_scripts() {
    let mut watched = start_watched();
    watched.eval(
        "redis.call('set', 'foo', 'bar') redis.pcall('nope') redis.pcall('get')
        return redis.pcall('incr', 'foo')",
    );
    let expected = [r#"[0 lua] "set" "foo" "bar""#, r#"[0 lua] "incr" "foo""#];
    assert_eq!(watched.monitored()[1..], expected);
}

#[test]
fn monitor_shows_scripts_in_transactions() {
    let mut watched = start_watched();
    watched.ask("MULTI");
    watched.eval("return redis.call('get', 'foo')");
    watched.ask("EXEC");
    let expected = [
        r#"[0] "MULTI""#,
        r#"[0] "EVAL" "return redis.call('get', 'foo')" "0""#,
        r#"[0 lua] "get" "foo""#,
        r#"[0] "EXEC""#,
    ];
    assert_eq!(watched.monitored(), expected);
}

#[test]
fn the_slow_log_has_commands_of_scripts_before_the_script() {
    let mut watched = start_watched();
    watched.eval("redis.call('set', 'foo', 'bar') return redis.pcall('GeT', 'foo')");
    let expected = [
        "set foo bar",
        "GeT foo",
        "EVAL redis.call('set', 'foo', 'bar') return redis.pcall('GeT', 'foo') 0",
    ];
    assert_eq!(watched.logged(), expected);
}

#[test]
fn the_slow_log_has_commands_of_functions() {
    let mut watched = start_watched();
    watched.load_library();
    assert_eq!(watched.ask("FCALL store 1 foo bar"), ["+OK"]);
    assert_eq!(watched.logged(), ["set foo bar", "FCALL store 1 foo bar"]);
}

#[test]
fn changing_commands_of_scripts_are_shown_as_called() {
    let mut watched = start_watched();
    watched.eval(
        "redis.call('set', 'a', '1', 'ex', '100')
        redis.call('getex', 'a', 'ex', '100')
        redis.call('incrbyfloat', 'a', '1.5')
        redis.call('sadd', 's', 'one')
        redis.call('spop', 's')
        return 1",
    );
    let monitored = [
        r#"[0 lua] "set" "a" "1" "ex" "100""#,
        r#"[0 lua] "getex" "a" "ex" "100""#,
        r#"[0 lua] "incrbyfloat" "a" "1.5""#,
        r#"[0 lua] "sadd" "s" "one""#,
        r#"[0 lua] "spop" "s""#,
    ];
    let logged = [
        "set a 1 ex 100",
        "getex a ex 100",
        "incrbyfloat a 1.5",
        "sadd s one",
        "spop s",
    ];
    assert_eq!(watched.logged()[..5], logged);
    assert_eq!(watched.monitored()[1..6], monitored);
}

#[test]
fn passwords_in_commands_of_scripts_are_hidden() {
    for (options, monitored, logged) in [
        (
            "'AUTH', 'secret'",
            r#""AUTH" "(redacted)""#,
            "AUTH (redacted)",
        ),
        (
            "'AUTH2', 'user', 'secret'",
            r#""AUTH2" "(redacted)" "(redacted)""#,
            "AUTH2 (redacted) (redacted)",
        ),
    ] {
        let mut watched = start_watched();
        let start = "return redis.pcall('migrate', '127.0.0.1', '1', 'key', '0', '100'";
        watched.eval(&format!("{start}, {options})"));
        let command = format!("migrate 127.0.0.1 1 key 0 100 {logged}");
        assert_eq!(watched.logged()[0], command);
        let command = r#"[0 lua] "migrate" "127.0.0.1" "1" "key" "0" "100""#;
        assert_eq!(watched.monitored()[1], format!("{command} {monitored}"));
    }
}

#[test]
fn the_slow_log_has_waiting_commands_when_they_end() {
    let mut watched = start_watched();
    watched.wait_and_wake("BLPOP list 0", "RPUSH list a");
}

#[test]
fn the_slow_log_has_other_waiting_commands_when_they_end() {
    let mut watched = start_watched();
    for (line, wake) in [
        ("BLMOVE list to LEFT LEFT 0", "RPUSH list a"),
        ("BLMPOP 0 1 list LEFT", "RPUSH list a"),
        ("BZPOPMIN sorted 0", "ZADD sorted 1 a"),
        ("XREAD BLOCK 0 STREAMS stream $", "XADD stream 1-1 f v"),
    ] {
        watched.wait_and_wake(line, wake);
    }
}

#[test]
fn monitor_shows_queued_commands_as_sent() {
    let mut watched = start_watched();
    run(&mut watched.other, "multi", OK);
    run(&mut watched.other, "sEt foo Bar eX 100", QUEUED);
    run(&mut watched.other, "getex foo ex 100", QUEUED);
    assert_eq!(watched.monitored(), [r#"[0] "multi""#]);
    watched.ask("exec");
    let expected = [
        r#"[0] "sEt" "foo" "Bar" "eX" "100""#,
        r#"[0] "getex" "foo" "ex" "100""#,
        r#"[0] "exec""#,
    ];
    assert_eq!(watched.monitored(), expected);
}

#[test]
fn the_slow_log_has_no_commands_that_did_not_run() {
    let mut watched = start_watched();
    for line in ["MULTI", "SET foo bar", "DISCARD", "GET"] {
        watched.ask(line);
    }
    for line in ["MULTI", "SET foo bar", "GET", "EXEC"] {
        watched.ask(line);
    }
    assert_eq!(watched.logged(), ["MULTI", "DISCARD", "MULTI", "EXEC"]);
}

#[test]
fn the_slow_log_has_slow_commands_of_a_transaction_and_exec() {
    let mut watched = watch(start_server_with(&["--enable-debug-command", "yes"], &[]));
    let line = "CONFIG SET slowlog-log-slower-than 100000";
    run(&mut watched.reader, line, OK);
    run(&mut watched.reader, "SLOWLOG RESET", OK);
    for line in ["MULTI", "DEBUG SLEEP 0.12", "PING", "EXEC"] {
        watched.ask(line);
    }
    assert_eq!(watched.logged(), ["DEBUG SLEEP 0.12", "EXEC"]);
}

#[test]
fn monitor_shows_bytes_7_and_8_as_letters() {
    let mut watched = start_watched();
    run(&mut watched.other, "PING \x07\x08", b"$2\r\n\x07\x08\r\n");
    assert_eq!(watched.monitored(), [r#"[0] "PING" "\a\b""#]);
}

#[test]
fn monitor_shows_every_byte() {
    let mut watched = start_watched();
    let bytes: Vec<u8> = (0..=255).collect();
    watched.other.send(&request(&[b"SET", b"key", &bytes]));
    watched.other.expect_reply(OK);
    let mut expected = String::new();
    for byte in bytes {
        match byte {
            7 => expected.push_str("\\a"),
            8 => expected.push_str("\\b"),
            b'\t' => expected.push_str("\\t"),
            b'\n' => expected.push_str("\\n"),
            b'\r' => expected.push_str("\\r"),
            b'"' => expected.push_str("\\\""),
            b'\\' => expected.push_str("\\\\"),
            b' '..=b'~' => expected.push(byte.into()),
            _ => expected.push_str(&format!("\\x{byte:02x}")),
        }
    }
    let expected = format!(r#"[0] "SET" "key" "{expected}""#);
    assert_eq!(watched.monitored(), [expected]);
}
