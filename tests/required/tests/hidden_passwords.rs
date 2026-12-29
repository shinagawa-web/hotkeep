use support::{Connection, OK, OwnServer, request, run, start_server};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const HIDDEN: &str = "(redacted)";
const LOGS: [&str; 3] = [
    "SLOWLOG GET -1",
    "COMMANDLOG GET -1 slow",
    "COMMANDLOG GET -1 large-request",
];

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

fn start_watched() -> Watched {
    let server = start_server();
    let [mut monitor, mut other, reader] =
        ["monitor: ", "other: ", "reader: "].map(|name| server.connect(name));
    run(&mut other, "SET key value", OK);
    for name in ["slowlog-log-slower-than", "commandlog-request-larger-than"] {
        run(&mut other, &format!("CONFIG SET {name} 0"), OK);
    }
    run(&mut monitor, "MONITOR", OK);
    Watched {
        _server: server,
        monitor,
        other,
        reader,
    }
}

impl Watched {
    fn expect_shown(&mut self, shown: &str) {
        self.expect_monitored(shown);
        self.expect_logged(shown);
    }

    fn expect_monitored(&mut self, shown: &str) {
        let words: Vec<_> = shown.split(' ').map(|word| format!("\"{word}\"")).collect();
        let start = format!("] {} ", words[0]);
        let line = loop {
            let line = read_line(&mut self.monitor);
            if line.contains(&start) {
                break line;
            }
        };
        let (_, command) = line.split_once("] ").unwrap();
        assert_eq!(command, words.join(" "));
    }

    fn expect_logged(&mut self, shown: &str) {
        let words: Vec<_> = shown.split(' ').collect();
        for log in LOGS {
            let reply = ask(&mut self.reader, log);
            let place = reply.iter().position(|text| text == words[0]);
            let place = place.unwrap_or_else(|| panic!("{log} has no {}", words[0]));
            let count: usize = reply[place - 1][1..].parse().unwrap();
            assert_eq!(reply[place..place + count], words, "{log}");
        }
    }

    fn check_migrate(&mut self, key: &str, cases: &[(&str, &str)]) {
        for (options, shown) in cases {
            println!("{options}");
            let start = format!("MIGRATE 127.0.0.1 1 {key} 0 1000 ");
            let reply = ask(&mut self.other, &format!("{start}{options}"));
            assert!(reply[0].starts_with('-'), "{reply:?}");
            self.expect_shown(&format!("{start}{shown}"));
        }
    }
}

#[test]
fn the_password_of_migrate() {
    start_watched().check_migrate(
        "key",
        &[
            ("AUTH secret", "AUTH (redacted)"),
            ("auth secret", "auth (redacted)"),
            ("COPY AUTH secret REPLACE", "COPY AUTH (redacted) REPLACE"),
            ("AUTH one AUTH two", "AUTH (redacted) AUTH (redacted)"),
        ],
    );
}

#[test]
fn the_user_and_the_password_of_migrate() {
    start_watched().check_migrate(
        "key",
        &[
            ("AUTH2 user secret", "AUTH2 (redacted) (redacted)"),
            ("auth2 user secret", "auth2 (redacted) (redacted)"),
            (
                "AUTH2 user secret COPY REPLACE",
                "AUTH2 (redacted) (redacted) COPY REPLACE",
            ),
        ],
    );
}

#[test]
fn keys_after_the_password_of_migrate() {
    start_watched().check_migrate(
        "",
        &[
            ("AUTH secret KEYS key", "AUTH (redacted) KEYS key"),
            (
                "AUTH2 user secret KEYS key AUTH other",
                "AUTH2 (redacted) (redacted) KEYS key AUTH other",
            ),
        ],
    );
}

#[test]
fn migrate_with_a_wrong_number_of_words() {
    let mut watched = start_watched();
    watched.check_migrate(
        "key",
        &[
            ("AUTH", "AUTH"),
            ("AUTH2", "AUTH2"),
            ("AUTH2 user", "AUTH2 (redacted)"),
            ("AUTH secret more", "AUTH (redacted) more"),
            ("AUTH2 user secret more", "AUTH2 (redacted) (redacted) more"),
            ("WRONG AUTH secret", "WRONG AUTH (redacted)"),
        ],
    );
    let error = b"-ERR wrong number of arguments for 'migrate' command\r\n";
    run(&mut watched.other, "MIGRATE AUTH secret", error);
    for log in LOGS {
        let reply = ask(&mut watched.reader, log);
        assert!(!reply.iter().any(|text| text == "secret"), "{reply:?}");
    }
}

#[test]
fn migrate_in_a_transaction() {
    let mut watched = start_watched();
    let start = "MIGRATE 127.0.0.1 1 key 0 1000";
    for (options, shown) in [
        ("AUTH secret", "AUTH (redacted)"),
        ("AUTH2 user secret", "AUTH2 (redacted) (redacted)"),
    ] {
        run(&mut watched.other, "MULTI", OK);
        run(&mut watched.other, &format!("{start} {options}"), QUEUED);
        assert_eq!(ask(&mut watched.other, "EXEC")[0], "*1");
        watched.expect_shown(&format!("{start} {shown}"));
    }
}

#[test]
fn passwords_of_other_commands() {
    let mut watched = start_watched();
    for (line, shown) in [
        ("AUTH secret", "AUTH (redacted)"),
        ("AUTH user secret", "AUTH (redacted) (redacted)"),
        (
            "HELLO 2 AUTH user secret",
            "HELLO 2 AUTH (redacted) (redacted)",
        ),
    ] {
        println!("{line}");
        ask(&mut watched.other, line);
        watched.expect_shown(shown);
    }
    for name in ["requirepass", "masterauth", "primaryauth", "PrimaryAuth"] {
        run(&mut watched.other, &format!("CONFIG SET {name} secret"), OK);
        watched.expect_logged(&format!("CONFIG SET {name} {HIDDEN}"));
    }
}
