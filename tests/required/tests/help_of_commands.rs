use support::{Connection, OK, on_connection, request, run, start_server, start_server_with};

const LINES: [(&str, &[&str]); 4] = [
    (
        "CLIENT",
        &[
            "GETNAME",
            "ID",
            "INFO",
            "KILL <ip:port>",
            "KILL <option> <value> [<option> <value> [...]]",
            "LIST [options ...]",
            "NO-EVICT (ON|OFF)",
            "NO-TOUCH (ON|OFF)",
            "SETINFO <option> <value>",
            "SETNAME <name>",
            "UNPAUSE",
        ],
    ),
    (
        "COMMAND",
        &[
            "(no subcommand)",
            "COUNT",
            "GETKEYS <full-command>",
            "INFO [<command-name> ...]",
        ],
    ),
    (
        "CONFIG",
        &["GET <pattern>", "RESETSTAT", "SET <directive> <value>"],
    ),
    (
        "PUBSUB",
        &[
            "CHANNELS [<pattern>]",
            "NUMPAT",
            "NUMSUB [<channel> ...]",
            "SHARDCHANNELS [<pattern>]",
            "SHARDNUMSUB [<shardchannel> ...]",
        ],
    ),
];

fn first_line(command: &str) -> String {
    format!("+{command} <subcommand> [<arg> [value] [opt] ...]. Subcommands are:")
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

fn expect_help(connection: &mut Connection, command: &str, subcommands: &[&str]) {
    let count = receive_line(connection);
    let count = count.strip_prefix('*').expect(&count).parse().unwrap();
    let lines: Vec<_> = (0..count).map(|_| receive_line(connection)).collect();
    assert!(lines.iter().all(|line| line.starts_with('+')), "{lines:?}");
    assert_eq!(lines[0], first_line(command));
    assert_eq!(lines[count - 2], "+HELP");
    for subcommand in subcommands {
        let wanted = format!("+{subcommand}");
        let place = lines.iter().position(|line| *line == wanted);
        let place = place.unwrap_or_else(|| panic!("no {subcommand} in {lines:?}"));
        assert!(lines[place + 1].starts_with("+    "), "{lines:?}");
    }
    assert!(lines[count - 1].starts_with("+    "), "{lines:?}");
}

#[test]
fn help_lists_the_subcommands() {
    on_connection(|connection| {
        for (command, subcommands) in LINES {
            let line = format!("{command} HELP");
            for line in [&line, &line.to_lowercase()] {
                send(connection, line);
                expect_help(connection, command, subcommands);
            }
        }
    });
}

#[test]
fn help_takes_no_arguments() {
    on_connection(|connection| {
        for (command, _) in LINES {
            let small = command.to_lowercase();
            let error = format!("-ERR wrong number of arguments for '{small}|help' command\r\n");
            run(connection, &format!("{command} HELP me"), error.as_bytes());
        }
    });
}

#[test]
fn help_in_a_transaction() {
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        for (command, _) in LINES {
            run(connection, &format!("{command} HELP"), b"+QUEUED\r\n");
        }
        send(connection, "EXEC");
        connection.expect_reply(b"*4\r\n");
        for (command, subcommands) in LINES {
            expect_help(connection, command, subcommands);
        }
    });
}

#[test]
fn help_needs_a_login() {
    let server = start_server_with(&[], &[("PASSWORD", "secret")]);
    let mut connection = server.connect("");
    for (command, _) in LINES {
        let refused = b"-NOAUTH Authentication required.\r\n";
        run(&mut connection, &format!("{command} HELP"), refused);
    }
    run(&mut connection, "AUTH secret", OK);
    for (command, subcommands) in LINES {
        send(&mut connection, &format!("{command} HELP"));
        expect_help(&mut connection, command, subcommands);
    }
}

#[test]
fn help_in_a_script() {
    on_connection(|connection| {
        for command in ["COMMAND", "PUBSUB"] {
            let script = format!("return redis.call('{command}', 'HELP')[1]");
            connection.send(&request(&[b"EVAL", script.as_bytes(), b"0"]));
            connection.expect_reply(format!("{}\r\n", first_line(command)).as_bytes());
        }
    });
}

#[test]
fn help_is_described() {
    let server = start_server();
    let mut connection = server.connect("");
    for (command, categories) in [
        ("client", "*2\r\n+@slow\r\n+@connection\r\n"),
        ("command", "*2\r\n+@slow\r\n+@connection\r\n"),
        ("config", "*1\r\n+@slow\r\n"),
        ("pubsub", "*1\r\n+@slow\r\n"),
    ] {
        let name = format!("{command}|help");
        let start = format!("*1\r\n*10\r\n${}\r\n{name}\r\n:2\r\n", name.len());
        let flags = "*2\r\n+loading\r\n+stale\r\n:0\r\n:0\r\n:0\r\n";
        let expected = [&start, flags, categories, "*0\r\n*0\r\n*0\r\n"].concat();
        let line = format!("COMMAND INFO {name}");
        run(&mut connection, &line, expected.as_bytes());
    }
}
