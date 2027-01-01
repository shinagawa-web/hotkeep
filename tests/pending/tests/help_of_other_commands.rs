use support::{
    Connection, OK, on_connection, request, run, start_cluster, start_server, start_server_with,
};

const LINES: [(&str, &[&str]); 9] = [
    (
        "SCRIPT",
        &[
            "EXISTS <sha1> [<sha1> ...]",
            "FLUSH [ASYNC|SYNC]",
            "KILL",
            "LOAD <script>",
            "SHOW <sha1>",
        ],
    ),
    (
        "FUNCTION",
        &[
            "DUMP",
            "FLUSH [ASYNC|SYNC]",
            "KILL",
            "LIST [LIBRARYNAME PATTERN] [WITHCODE]",
            "STATS",
        ],
    ),
    ("MEMORY", &["USAGE <key> [SAMPLES <count>]"]),
    ("SLOWLOG", &["GET [<count>]", "LEN", "RESET"]),
    (
        "COMMANDLOG",
        &["GET <count> <type>", "LEN <type>", "RESET <type>"],
    ),
    (
        "LATENCY",
        &[
            "DOCTOR",
            "HISTOGRAM [COMMAND ...]",
            "HISTORY <event>",
            "LATEST",
            "RESET [<event> ...]",
        ],
    ),
    ("ACL", &["WHOAMI"]),
    ("MODULE", &["LIST"]),
    ("HOTKEYS", &["GET", "RESET"]),
];
const CLUSTER: &[&str] = &[
    "ADDSLOTS <slot> [<slot> ...]",
    "COUNTKEYSINSLOT <slot>",
    "FAILOVER [FORCE|TAKEOVER]",
    "FORGET <node-id>",
    "GETKEYSINSLOT <slot> <count>",
    "INFO",
    "KEYSLOT <key>",
    "MYID",
    "NODES",
    "REPLICAS <node-id>",
    "REPLICATE <node-id>",
    "RESET [HARD|SOFT]",
    "SHARDS",
    "SLOTS",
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

fn expect_first_line_in_scripts(connection: &mut Connection, command: &str) {
    let script = format!("return redis.call('{command}', 'HELP')[1]");
    for run in [&b"EVAL"[..], b"EVAL_RO"] {
        connection.send(&request(&[run, script.as_bytes(), b"0"]));
        connection.expect_reply(format!("{}\r\n", first_line(command)).as_bytes());
    }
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
        connection.expect_reply(b"*9\r\n");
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
        let commands = LINES.iter().map(|(command, _)| *command);
        for command in commands.chain(["CLIENT", "CONFIG"]) {
            expect_first_line_in_scripts(connection, command);
        }
    });
}

#[test]
fn help_is_described() {
    let server = start_server();
    let mut connection = server.connect("");
    for (command, _) in LINES {
        let categories = match command {
            "SCRIPT" | "FUNCTION" => "*2\r\n+@slow\r\n+@scripting\r\n",
            _ => "*1\r\n+@slow\r\n",
        };
        let name = format!("{}|help", command.to_lowercase());
        let start = format!("*1\r\n*10\r\n${}\r\n{name}\r\n:2\r\n", name.len());
        let flags = "*2\r\n+loading\r\n+stale\r\n:0\r\n:0\r\n:0\r\n";
        let expected = [&start, flags, categories, "*0\r\n*0\r\n*0\r\n"].concat();
        let line = format!("COMMAND INFO {name}");
        run(&mut connection, &line, expected.as_bytes());
    }
}

#[test]
fn help_has_no_keys() {
    on_connection(|connection| {
        for (command, _) in LINES {
            let line = format!("COMMAND GETKEYS {command} HELP");
            run(
                connection,
                &line,
                b"-ERR The command has no key arguments\r\n",
            );
        }
    });
}

#[test]
fn help_of_cluster() {
    let servers = start_cluster(1);
    let mut connection = servers[0].connect("");
    for line in ["CLUSTER HELP", "cluster help"] {
        send(&mut connection, line);
        expect_help(&mut connection, "CLUSTER", CLUSTER);
    }
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "CLUSTER HELP", b"+QUEUED\r\n");
    send(&mut connection, "EXEC");
    connection.expect_reply(b"*1\r\n");
    expect_help(&mut connection, "CLUSTER", CLUSTER);
    expect_first_line_in_scripts(&mut connection, "CLUSTER");
    let error = b"-ERR wrong number of arguments for 'cluster|help' command\r\n";
    run(&mut connection, "CLUSTER HELP me", error);
}
