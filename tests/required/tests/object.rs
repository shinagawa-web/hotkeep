use support::{Connection, MISSING, OK, bulk, check, on_connection, request, run};

const SUBCOMMANDS: [&str; 4] = ["ENCODING", "REFCOUNT", "IDLETIME", "FREQ"];
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const MOST_SECONDS: u64 = 60;
const MAKE: [(&str, &[u8]); 10] = [
    ("SET KEY word", OK),
    ("SET KEY 1.5", OK),
    ("SET KEY 007", OK),
    ("SET KEY LONG", OK),
    ("APPEND KEY text", b":4\r\n"),
    ("RPUSH KEY 1 2", b":2\r\n"),
    ("SADD KEY 1 2", b":2\r\n"),
    ("SADD KEY a b", b":2\r\n"),
    ("HSET KEY f 1", b":1\r\n"),
    ("ZADD KEY 1 a", b":1\r\n"),
];

fn wrong_count(name: &str) -> Vec<u8> {
    format!("-ERR wrong number of arguments for '{name}' command\r\n").into_bytes()
}

fn unknown(name: &str) -> Vec<u8> {
    format!("-ERR unknown subcommand '{name}'. Try OBJECT HELP.\r\n").into_bytes()
}

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn receive_number(connection: &mut Connection, start: char) -> u64 {
    let line = receive_line(connection);
    let number = line.strip_prefix(start).and_then(|text| text.parse().ok());
    number.unwrap_or_else(|| panic!("expected a number after {start:?}, received {line:?}"))
}

fn make_each(connection: &mut Connection, name: &str) -> Vec<String> {
    let long = "x".repeat(1000);
    let mut keys = Vec::new();
    for (number, (make, reply)) in MAKE.into_iter().enumerate() {
        let key = format!("{name}-{number}");
        let line = make.replace("KEY", &key).replace("LONG", &long);
        run(connection, &line, reply);
        keys.push(key);
    }
    keys
}

#[test]
fn a_missing_key() {
    on_connection(|connection| {
        for subcommand in SUBCOMMANDS {
            run(connection, &format!("OBJECT {subcommand} none"), MISSING);
            let line = format!("object {} none", subcommand.to_lowercase());
            run(connection, &line, MISSING);
        }
        run(connection, "EXISTS none", b":0\r\n");
    });
}

#[test]
fn a_deleted_key() {
    on_connection(|connection| {
        run(connection, "SET deleted 5", OK);
        run(connection, "OBJECT ENCODING deleted", &bulk(b"int"));
        run(connection, "DEL deleted", b":1\r\n");
        for subcommand in SUBCOMMANDS {
            run(connection, &format!("OBJECT {subcommand} deleted"), MISSING);
        }
    });
}

#[test]
fn small_whole_numbers_are_int() {
    on_connection(|connection| {
        for number in ["0", "1", "42", "-7", "9999", "123456"] {
            run(connection, &format!("SET whole {number}"), OK);
            run(connection, "OBJECT ENCODING whole", &bulk(b"int"));
            run(connection, "object encoding whole", &bulk(b"int"));
        }
        run(connection, "INCR whole-counted", b":1\r\n");
        run(connection, "OBJECT ENCODING whole-counted", &bulk(b"int"));
    });
}

#[test]
fn other_values_have_an_encoding() {
    on_connection(|connection| {
        for key in make_each(connection, "encoding") {
            send(connection, &format!("OBJECT ENCODING {key}"));
            let length = receive_number(connection, '$');
            let text = receive_line(connection);
            assert!(length > 0 && text.len() as u64 == length, "{key}: {text:?}");
        }
    });
}

#[test]
fn reference_counts_are_positive() {
    on_connection(|connection| {
        for key in make_each(connection, "count") {
            send(connection, &format!("OBJECT REFCOUNT {key}"));
            assert!(receive_number(connection, ':') > 0);
        }
    });
}

#[test]
fn a_key_just_used_is_hardly_idle() {
    on_connection(|connection| {
        for key in make_each(connection, "idle") {
            send(connection, &format!("OBJECT IDLETIME {key}"));
            let seconds = receive_number(connection, ':');
            assert!(seconds < MOST_SECONDS, "{key} is idle for {seconds} s");
        }
    });
}

#[test]
fn help_names_the_subcommands() {
    on_connection(|connection| {
        for line in ["OBJECT HELP", "object help"] {
            send(connection, line);
            let count = receive_number(connection, '*');
            let lines: Vec<_> = (0..count).map(|_| receive_line(connection)).collect();
            assert!(lines.iter().all(|line| line.starts_with('+')), "{lines:?}");
            for subcommand in SUBCOMMANDS {
                let start = format!("+{subcommand}");
                assert!(
                    lines.iter().any(|line| line.starts_with(&start)),
                    "no {subcommand} in {lines:?}"
                );
            }
        }
    });
}

#[test]
fn wrong_numbers_of_arguments() {
    on_connection(|connection| {
        run(connection, "SET arguments 5", OK);
        run(connection, "OBJECT", &wrong_count("object"));
        run(connection, "OBJECT HELP me", &wrong_count("object|help"));
        for subcommand in SUBCOMMANDS {
            let small = subcommand.to_lowercase();
            let reply = wrong_count(&format!("object|{small}"));
            for line in [
                format!("OBJECT {subcommand}"),
                format!("OBJECT {subcommand} arguments arguments"),
                format!("object {small} none none none"),
            ] {
                run(connection, &line, &reply);
            }
        }
    });
}

#[test]
fn unknown_subcommands() {
    check(&[
        ("SET unknown 5", OK),
        ("OBJECT FOO", &unknown("FOO")),
        ("OBJECT foo unknown", &unknown("foo")),
        ("OBJECT Foo unknown none", &unknown("Foo")),
        ("OBJECT ENCODINGS unknown", &unknown("ENCODINGS")),
        ("OBJECT unknown ENCODING", &unknown("unknown")),
    ]);
}

#[test]
fn inside_a_transaction() {
    check(&[
        ("MULTI", OK),
        ("SET queued 5", b"+QUEUED\r\n"),
        ("OBJECT ENCODING queued", b"+QUEUED\r\n"),
        ("OBJECT IDLETIME queued-none", b"+QUEUED\r\n"),
        ("EXEC", b"*3\r\n+OK\r\n$3\r\nint\r\n$-1\r\n"),
        ("MULTI", OK),
        ("OBJECT ENCODING", &wrong_count("object|encoding")),
        ("EXEC", ABORTED),
        ("MULTI", OK),
        ("OBJECT FOO queued", &unknown("FOO")),
        ("EXEC", ABORTED),
    ]);
}
