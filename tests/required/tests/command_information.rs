use Value::{List, Missing, Number, Text};
use support::{Connection, MISSING, OK, check, on_connection, request, run};

const RESP3_MISSING: &[u8] = b"_\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const COUNT_COUNT: &[u8] = b"-ERR wrong number of arguments for 'command|count' command\r\n";
const UNKNOWN: &[u8] = b"-ERR unknown subcommand 'NOPE'. Try COMMAND HELP.\r\n";

#[derive(Debug, PartialEq)]
enum Value {
    Missing,
    Number(i64),
    Text(String),
    List(Vec<Value>),
}

fn read_value(connection: &mut Connection) -> Value {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let line = String::from_utf8(line).unwrap();
    let (start, rest) = line.trim_end().split_at(1);
    let number = || rest.parse().unwrap();
    let mut list = |length| List((0..length).map(|_| read_value(connection)).collect());
    match start {
        "_" => Missing,
        "+" => Text(rest.into()),
        ":" => Number(number()),
        "*" | "~" => list(number()),
        "%" => list(2 * number()),
        "$" if rest == "-1" => Missing,
        "$" => {
            let mut text = connection.receive_exactly(number() as usize + 2);
            text.truncate(text.len() - 2);
            Text(String::from_utf8(text).unwrap())
        }
        _ => panic!("a reply starts with {line:?}"),
    }
}

fn ask(connection: &mut Connection, line: &str) -> Value {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    read_value(connection)
}

fn ask_list(connection: &mut Connection, line: &str) -> Vec<Value> {
    match ask(connection, line) {
        List(values) => values,
        other => panic!("{line} was answered {other:?}"),
    }
}

fn hello_3(connection: &mut Connection) {
    ask_list(connection, "HELLO 3");
    run(connection, "GET never-set", RESP3_MISSING);
}

fn check_command(value: &Value, name: &str, arguments: i64, first_key: i64) {
    let List(parts) = value else {
        panic!("{name} is described by {value:?}");
    };
    assert!(parts.len() > 3, "{name} is described by {value:?}");
    assert_eq!(parts[0], Text(name.into()));
    assert_eq!(parts[1], Number(arguments), "arguments of {name}");
    assert_eq!(parts[3], Number(first_key), "first key of {name}");
}

fn check_all(connection: &mut Connection, line: &str) {
    let commands = ask_list(connection, line);
    let count = ask(connection, "COMMAND COUNT");
    assert_eq!(Number(commands.len() as i64), count);
    let get = Text("get".into());
    let mut found = commands
        .iter()
        .filter(|command| matches!(command, List(parts) if parts.first() == Some(&get)));
    check_command(found.next().expect("no get"), "get", 2, 1);
    assert_eq!(found.next(), None, "get is there twice");
}

#[test]
fn command_count() {
    on_connection(|connection| {
        let count = ask(connection, "COMMAND COUNT");
        assert!(matches!(count, Number(1..)), "the count is {count:?}");
        assert_eq!(ask(connection, "command count"), count);
        hello_3(connection);
        assert_eq!(ask(connection, "COMMAND COUNT"), count);
    });
}

#[test]
fn command_without_arguments() {
    on_connection(|connection| {
        check_all(connection, "COMMAND");
        check_all(connection, "command");
        hello_3(connection);
        check_all(connection, "COMMAND");
    });
}

#[test]
fn command_info_without_names() {
    on_connection(|connection| check_all(connection, "COMMAND INFO"));
}

#[test]
fn command_info() {
    on_connection(|connection| {
        for _ in 0..2 {
            for line in ["COMMAND INFO GET", "command info get", "COMMAND INFO Get"] {
                let commands = ask_list(connection, line);
                assert_eq!(commands.len(), 1);
                check_command(&commands[0], "get", 2, 1);
            }
            hello_3(connection);
        }
    });
}

#[test]
fn command_info_for_an_unknown_name() {
    on_connection(|connection| {
        let two = |missing: &[u8]| [b"*2\r\n", missing, missing].concat();
        run(connection, "COMMAND INFO nope", b"*1\r\n$-1\r\n");
        run(connection, "COMMAND INFO nope other", &two(MISSING));
        run(connection, "COMMAND INFO ", b"*1\r\n$-1\r\n");
        hello_3(connection);
        run(connection, "COMMAND INFO nope", b"*1\r\n_\r\n");
        run(connection, "COMMAND INFO nope other", &two(RESP3_MISSING));
    });
}

#[test]
fn command_info_for_several_names() {
    on_connection(|connection| {
        let commands = ask_list(connection, "COMMAND INFO set nope GET ping get mget");
        assert_eq!(commands.len(), 6);
        check_command(&commands[0], "set", -3, 1);
        assert_eq!(commands[1], Missing);
        check_command(&commands[2], "get", 2, 1);
        check_command(&commands[3], "ping", -1, 0);
        check_command(&commands[4], "get", 2, 1);
        check_command(&commands[5], "mget", -2, 1);
    });
}

#[test]
fn command_inside_a_transaction() {
    on_connection(|connection| {
        let count = ask(connection, "COMMAND COUNT");
        for _ in 0..2 {
            run(connection, "MULTI", OK);
            for line in ["COMMAND COUNT", "COMMAND INFO nope get", "COMMAND"] {
                run(connection, line, QUEUED);
            }
            let replies = ask_list(connection, "EXEC");
            let [first, List(info), List(all)] = replies.as_slice() else {
                panic!("EXEC was answered {replies:?}");
            };
            assert_eq!(*first, count);
            assert_eq!(info.len(), 2);
            assert_eq!(info[0], Missing);
            check_command(&info[1], "get", 2, 1);
            assert_eq!(Number(all.len() as i64), count);
            hello_3(connection);
        }
    });
}

#[test]
fn refused_forms_of_command() {
    for (line, error) in [
        ("COMMAND COUNT text", COUNT_COUNT),
        ("command count a b", COUNT_COUNT),
        ("COMMAND NOPE", UNKNOWN),
        ("command NOPE get", UNKNOWN),
    ] {
        check(&[
            (line, error),
            ("MULTI", OK),
            (line, error),
            ("EXEC", ABORTED),
        ]);
    }
}
