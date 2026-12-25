use support::{Connection, MISSING, OK, bulk, exchange, get, on_connection, request, set};

type Command<'a> = &'a [&'a [u8]];

const RESP3_MISSING: &[u8] = b"_\r\n";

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

fn read_hello_reply(connection: &mut Connection, start: u8, version: &str) {
    let reply = read_value(connection, b"+-:$*%");
    let end = reply.iter().position(|byte| *byte == b'\n').unwrap();
    let proto = format!("$5\r\nproto\r\n:{version}\r\n").into_bytes();
    assert!(
        reply[0] == start
            && (start == b'%' || number(&reply[..=end]) % 2 == 0)
            && reply.windows(proto.len()).any(|part| part == proto),
        "HELLO {version} was answered \"{}\"",
        reply.escape_ascii()
    );
}

fn read_hello_2_reply(connection: &mut Connection) {
    read_hello_reply(connection, b'*', "2");
}

fn read_hello_3_reply(connection: &mut Connection) {
    read_hello_reply(connection, b'%', "3");
}

fn hello_2(connection: &mut Connection) {
    connection.send(&request(&[b"HELLO", b"2"]));
    read_hello_2_reply(connection);
}

fn hello_3(connection: &mut Connection) {
    connection.send(&request(&[b"HELLO", b"3"]));
    read_hello_3_reply(connection);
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
        hello_3(connection);
        let commands: [Command; 3] = [
            &[
                b"CLIENT",
                b"MAINT_NOTIFICATIONS",
                b"ON",
                b"moving-endpoint-type",
                b"internal-fqdn",
            ],
            &[b"CLIENT", b"SETINFO", b"LIB-NAME", b"redis-py"],
            &[b"CLIENT", b"SETINFO", b"LIB-VER", b"8.2.1"],
        ];
        for command in commands {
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
        read_hello_3_reply(connection);
        connection.send(&request(&[
            b"client",
            b"maint_notifications",
            b"on",
            b"moving-endpoint-type",
            b"internal-ip",
        ]));
        read_reply(connection);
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
    let commands: [Command; 10] = [
        &[b"HELLO"],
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

#[test]
fn replies_after_hello_3() {
    let cases: [(Command, &[u8]); 13] = [
        (&[b"GET", b"resp3"], b"_\r\n"),
        (&[b"PING"], b"+PONG\r\n"),
        (&[b"PING", b"hi"], b"$2\r\nhi\r\n"),
        (&[b"SET", b"resp3", b"value"], b"+OK\r\n"),
        (&[b"GET", b"resp3"], b"$5\r\nvalue\r\n"),
        (&[b"DEL", b"resp3"], b":1\r\n"),
        (&[b"DEL", b"resp3"], b":0\r\n"),
        (&[b"GET", b"resp3"], b"_\r\n"),
        (
            &[b"NOPE", b"a"],
            b"-ERR unknown command 'NOPE', with args beginning with: 'a' \r\n",
        ),
        (
            &[b"PING", b"a", b"b"],
            b"-ERR wrong number of arguments for 'ping' command\r\n",
        ),
        (
            &[b"GET"],
            b"-ERR wrong number of arguments for 'get' command\r\n",
        ),
        (
            &[b"SET", b"resp3"],
            b"-ERR wrong number of arguments for 'set' command\r\n",
        ),
        (
            &[b"DEL"],
            b"-ERR wrong number of arguments for 'del' command\r\n",
        ),
    ];
    on_connection(|connection| {
        hello_3(connection);
        for (command, reply) in cases {
            exchange(connection, &request(command), reply);
        }
    });
}

#[test]
fn hello_2_goes_back_to_resp2() {
    on_connection(|connection| {
        hello_3(connection);
        get(connection, b"back-to-2", RESP3_MISSING);
        hello_2(connection);
        get(connection, b"back-to-2", MISSING);
        hello_3(connection);
        get(connection, b"back-to-2", RESP3_MISSING);
    });
}

#[test]
fn protocol_belongs_to_one_connection() {
    on_connection(|before| {
        get(before, b"one-connection", MISSING);
        on_connection(|connection| {
            hello_3(connection);
            get(connection, b"one-connection", RESP3_MISSING);
            get(before, b"one-connection", MISSING);
            on_connection(|after| {
                get(after, b"one-connection", MISSING);
                hello_2(after);
            });
            get(connection, b"one-connection", RESP3_MISSING);
        });
    });
}

#[test]
fn refused_hello_keeps_the_protocol() {
    let unknown = b"-NOPROTO unsupported protocol version\r\n".as_slice();
    let no_number = b"-ERR Protocol version is not an integer or out of range\r\n".as_slice();
    let cases: [(&[u8], &[u8]); 4] = [
        (b"1", unknown),
        (b"4", unknown),
        (b"abc", no_number),
        (b"99999999999999999999", no_number),
    ];
    on_connection(|connection| {
        for (version, error) in cases {
            let refused = request(&[b"HELLO", version]);
            hello_2(connection);
            exchange(connection, &refused, error);
            get(connection, b"refused", MISSING);
            hello_3(connection);
            exchange(connection, &refused, error);
            get(connection, b"refused", RESP3_MISSING);
        }
    });
    on_connection(|connection| {
        exchange(connection, &request(&[b"HELLO", b"4"]), unknown);
        get(connection, b"refused", MISSING);
    });
}

#[test]
fn hello_between_commands_in_one_write() {
    on_connection(|connection| {
        connection.send(
            b"*2\r\n$3\r\nGET\r\n$7\r\nbetween\r\n\
              *2\r\n$5\r\nHELLO\r\n$1\r\n3\r\n\
              *2\r\n$3\r\nGET\r\n$7\r\nbetween\r\n\
              *2\r\n$5\r\nHELLO\r\n$1\r\n2\r\n\
              *2\r\n$3\r\nGET\r\n$7\r\nbetween\r\n",
        );
        connection.expect_reply(b"$-1\r\n");
        read_hello_3_reply(connection);
        connection.expect_reply(b"_\r\n");
        read_hello_2_reply(connection);
        connection.expect_reply(b"$-1\r\n");
    });
}
