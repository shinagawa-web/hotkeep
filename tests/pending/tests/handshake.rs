use support::{Connection, OK, bulk, exchange, get, on_connection, request, set};

type Command<'a> = &'a [&'a [u8]];

fn number(line: &[u8]) -> i64 {
    let text = String::from_utf8_lossy(&line[1..line.len() - 2]);
    match text.parse() {
        Ok(number) => number,
        Err(error) => panic!("\"{}\" has no number: {error}", line.escape_ascii()),
    }
}

fn read_value(connection: &mut Connection, types: &[u8]) -> Vec<u8> {
    let mut value = connection.receive_exactly(1);
    assert!(
        types.contains(&value[0]),
        "a reply starts with \"{}\"",
        value.escape_ascii()
    );
    while !value.ends_with(b"\r\n") {
        value.extend(connection.receive_exactly(1));
    }
    let inner = match value[0] {
        b':' => {
            number(&value);
            0
        }
        b'$' => {
            if let Ok(length) = usize::try_from(number(&value)) {
                value.extend(connection.receive_exactly(length + 2));
                assert!(value.ends_with(b"\r\n"), "a string has the wrong length");
            }
            0
        }
        b'*' => number(&value),
        b'%' => number(&value) * 2,
        _ => 0,
    };
    for _ in 0..inner {
        value.extend(read_value(connection, types));
    }
    value
}

fn read_reply(connection: &mut Connection) -> Vec<u8> {
    read_value(connection, b"+-:$*")
}

fn read_replies(connection: &mut Connection, count: usize) {
    for _ in 0..count {
        read_reply(connection);
    }
}

fn read_hello_2_reply(connection: &mut Connection) {
    let reply = read_reply(connection);
    assert!(
        reply.starts_with(b"-") || (reply.starts_with(b"*") && number_of_values(&reply) % 2 == 0),
        "go-redis takes an error or pairs, not \"{}\"",
        reply.escape_ascii()
    );
}

fn number_of_values(reply: &[u8]) -> i64 {
    let end = reply.iter().position(|byte| *byte == b'\n').unwrap();
    number(&reply[..=end])
}

fn read_hello_3_reply(connection: &mut Connection) -> bool {
    let reply = read_value(connection, b"+-:$*%");
    let accepted = reply.starts_with(b"%");
    if accepted {
        let version = b"$5\r\nproto\r\n:3\r\n";
        assert!(
            reply.windows(version.len()).any(|part| part == version),
            "redis-py needs proto 3 in \"{}\"",
            reply.escape_ascii()
        );
    } else {
        let text = reply.to_ascii_lowercase();
        assert!(
            text.starts_with(b"-err unknown command") || text.starts_with(b"-noproto "),
            "redis-py does not go on after \"{}\"",
            reply.escape_ascii()
        );
    }
    accepted
}

fn send_together(connection: &mut Connection, commands: &[Command]) {
    let requests: Vec<_> = commands.iter().map(|command| request(command)).collect();
    connection.send(&requests.concat());
}

fn check_set_and_get(connection: &mut Connection, key: &[u8]) {
    set(connection, key, b"value");
    get(connection, key, b"$5\r\nvalue\r\n");
}

#[test]
fn redis_py() {
    on_connection(|connection| {
        connection.send(&request(&[b"HELLO", b"3"]));
        let mut commands: Vec<Command> = vec![
            &[b"CLIENT", b"SETINFO", b"LIB-NAME", b"redis-py"],
            &[b"CLIENT", b"SETINFO", b"LIB-VER", b"8.2.1"],
        ];
        if read_hello_3_reply(connection) {
            commands.insert(
                0,
                &[
                    b"CLIENT",
                    b"MAINT_NOTIFICATIONS",
                    b"ON",
                    b"moving-endpoint-type",
                    b"internal-fqdn",
                ],
            );
        }
        for command in &commands {
            connection.send(&request(command));
        }
        read_replies(connection, commands.len());
        check_set_and_get(connection, b"redis-py");
    });
}

#[test]
fn redis_py_with_resp2() {
    on_connection(|connection| {
        connection.send(&request(&[b"CLIENT", b"SETINFO", b"LIB-NAME", b"redis-py"]));
        connection.send(&request(&[b"CLIENT", b"SETINFO", b"LIB-VER", b"8.2.1"]));
        read_replies(connection, 2);
        check_set_and_get(connection, b"redis-py-2");
    });
}

const NODE_REDIS: [Command; 4] = [
    &[b"HELLO", b"3"],
    &[b"CLIENT", b"SETINFO", b"LIB-VER", b"6.4.0"],
    &[b"CLIENT", b"SETINFO", b"LIB-NAME", b"node-redis"],
    &[
        b"CLIENT",
        b"MAINT_NOTIFICATIONS",
        b"ON",
        b"moving-endpoint-type",
        b"external-ip",
    ],
];

#[test]
fn node_redis() {
    on_connection(|connection| {
        send_together(connection, &NODE_REDIS);
        read_hello_3_reply(connection);
        read_replies(connection, 3);
        check_set_and_get(connection, b"node-redis");
    });
}

#[test]
fn node_redis_with_commands_in_the_same_write() {
    on_connection(|connection| {
        let mut commands = NODE_REDIS.to_vec();
        commands.push(&[b"SET", b"node-redis-same", b"value"]);
        commands.push(&[b"GET", b"node-redis-same"]);
        send_together(connection, &commands);
        read_hello_3_reply(connection);
        read_replies(connection, 3);
        connection.expect_reply(OK);
        connection.expect_reply(&bulk(b"value"));
    });
}

#[test]
fn node_redis_with_resp2_written_out() {
    on_connection(|connection| {
        connection.send(
            b"*4\r\n$6\r\nCLIENT\r\n$7\r\nSETINFO\r\n$7\r\nLIB-VER\r\n$5\r\n6.4.0\r\n\
              *4\r\n$6\r\nCLIENT\r\n$7\r\nSETINFO\r\n$8\r\nLIB-NAME\r\n$10\r\nnode-redis\r\n",
        );
        read_replies(connection, 2);
        exchange(
            connection,
            b"*3\r\n$3\r\nSET\r\n$12\r\nnode-redis-2\r\n$5\r\nvalue\r\n",
            b"+OK\r\n",
        );
        exchange(
            connection,
            b"*2\r\n$3\r\nGET\r\n$12\r\nnode-redis-2\r\n",
            b"$5\r\nvalue\r\n",
        );
    });
}

const GO_REDIS: [Command; 2] = [
    &[b"client", b"setinfo", b"LIB-NAME", b"go-redis(,go1.26.0)"],
    &[b"client", b"setinfo", b"LIB-VER", b"9.24.1"],
];

#[test]
fn go_redis() {
    on_connection(|connection| {
        connection.send(&request(&[b"hello", b"3"]));
        if read_hello_3_reply(connection) {
            connection.send(&request(&[
                b"client",
                b"maint_notifications",
                b"on",
                b"moving-endpoint-type",
                b"internal-ip",
            ]));
            read_reply(connection);
        }
        send_together(connection, &GO_REDIS);
        read_replies(connection, 2);
        check_set_and_get(connection, b"go-redis");
    });
}

#[test]
fn go_redis_with_resp2() {
    on_connection(|connection| {
        connection.send(&request(&[b"hello", b"2"]));
        read_hello_2_reply(connection);
        send_together(connection, &GO_REDIS);
        read_replies(connection, 2);
        check_set_and_get(connection, b"go-redis-2");
    });
}

#[test]
fn valkey_cli() {
    on_connection(|connection| {
        let commands: [Command; 3] = [&[b"COMMAND", b"DOCS"], &[b"INFO", b"SERVER"], &[b"COMMAND"]];
        for command in commands {
            connection.send(&request(command));
            read_reply(connection);
        }
        check_set_and_get(connection, b"valkey-cli");
    });
}

#[test]
fn other_forms_get_one_reply() {
    let commands: [Command; 13] = [
        &[b"HELLO"],
        &[b"HELLO", b"2"],
        &[b"HELLO", b"4"],
        &[b"HELLO", b"abc"],
        &[b"HELLO", b"2", b"SETNAME", b"app"],
        &[b"HELLO", b"2", b"AUTH", b"default", b"secret"],
        &[b"CLIENT"],
        &[b"CLIENT", b"SETNAME", b"app"],
        &[b"CLIENT", b"GETNAME"],
        &[b"CLIENT", b"ID"],
        &[b"CLIENT", b"NOPE"],
        &[b"CLIENT", b"SETINFO", b"LIB-NOPE", b"x"],
        &[b"CLIENT", b"SETINFO", b"LIB-NAME"],
    ];
    on_connection(|connection| {
        for (number, command) in commands.iter().enumerate() {
            connection.send(&request(command));
            read_reply(connection);
            let number = number.to_string();
            exchange(
                connection,
                &request(&[b"PING", number.as_bytes()]),
                &bulk(number.as_bytes()),
            );
        }
        check_set_and_get(connection, b"other-forms");
    });
}
