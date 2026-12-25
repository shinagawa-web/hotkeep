use std::thread::{Builder, scope};
use support::{Connection, MISSING, OK, bulk, exchange, get, on_connection, request};

const COUNT_ERROR: &[u8] = b"-ERR wrong number of arguments for 'get' command\r\n";
const SYNTAX_ERROR: &[u8] = b"-ERR syntax error\r\n";
const UNKNOWN_ERROR: &[u8] = b"-ERR unknown command 'NOPE', with args beginning with: 'one' \r\n";

type Command = (Vec<u8>, Vec<u8>);

fn command(arguments: &[&[u8]], reply: &[u8]) -> Command {
    (request(arguments), reply.to_vec())
}

fn inline(line: &[u8], reply: &[u8]) -> Command {
    (line.to_vec(), reply.to_vec())
}

fn ping(argument: &[u8]) -> Command {
    command(&[b"PING", argument], &bulk(argument))
}

fn split(commands: Vec<Command>) -> (Vec<u8>, Vec<Vec<u8>>) {
    let (requests, replies): (Vec<_>, Vec<_>) = commands.into_iter().unzip();
    (requests.concat(), replies)
}

fn pipeline(connection: &mut Connection, commands: Vec<Command>) {
    let (requests, replies) = split(commands);
    exchange(connection, &requests, &replies.concat());
}

fn long_pipeline(connection: &mut Connection, commands: Vec<Command>) {
    let (requests, replies) = split(commands);
    connection.send(&requests);
    for reply in replies {
        connection.expect_reply(&reply);
    }
}

fn check_error_at(position: usize) {
    let errors = [
        command(&[b"NOPE", b"one"], UNKNOWN_ERROR),
        command(&[b"GET", b"one", b"two"], COUNT_ERROR),
        command(
            &[
                b"SET",
                format!("refused-{position}").as_bytes(),
                b"value",
                b"extra",
            ],
            SYNTAX_ERROR,
        ),
    ];
    for (number, error) in errors.into_iter().enumerate() {
        let first = format!("first-{position}-{number}");
        let second = format!("second-{position}-{number}");
        let mut commands = vec![
            command(&[b"SET", first.as_bytes(), b"1"], OK),
            ping(b"between"),
            command(&[b"GET", first.as_bytes()], b"$1\r\n1\r\n"),
            command(&[b"SET", second.as_bytes(), b"two"], OK),
        ];
        commands.insert(position, error);
        on_connection(|connection| {
            pipeline(connection, commands);
            get(connection, first.as_bytes(), b"$1\r\n1\r\n");
            get(connection, second.as_bytes(), b"$3\r\ntwo\r\n");
            get(
                connection,
                format!("refused-{position}").as_bytes(),
                MISSING,
            );
        });
    }
}

#[test]
fn all_commands_together() {
    on_connection(|connection| {
        exchange(
            connection,
            b"*1\r\n$4\r\nPING\r\n\
              *3\r\n$3\r\nSET\r\n$3\r\nall\r\n$5\r\nvalue\r\n\
              *2\r\n$3\r\nGET\r\n$3\r\nall\r\n\
              *2\r\n$3\r\nDEL\r\n$3\r\nall\r\n\
              *2\r\n$3\r\nGET\r\n$3\r\nall\r\n",
            b"+PONG\r\n+OK\r\n$5\r\nvalue\r\n:1\r\n$-1\r\n",
        );
    });
}

#[test]
fn commands_take_effect_in_order() {
    on_connection(|connection| {
        pipeline(
            connection,
            vec![
                command(&[b"SET", b"order", b"one"], OK),
                command(&[b"GET", b"order"], b"$3\r\none\r\n"),
                command(&[b"SET", b"order", b"second"], OK),
                command(&[b"GET", b"order"], b"$6\r\nsecond\r\n"),
                command(&[b"DEL", b"order"], b":1\r\n"),
                command(&[b"GET", b"order"], MISSING),
            ],
        );
    });
}

#[test]
fn error_at_the_start() {
    check_error_at(0);
}

#[test]
fn error_in_the_middle() {
    check_error_at(2);
}

#[test]
fn error_at_the_end() {
    check_error_at(4);
}

#[test]
fn inline_and_array_mixed() {
    on_connection(|connection| {
        pipeline(
            connection,
            vec![
                inline(b"SET mixed one\r\n", OK),
                command(&[b"GET", b"mixed"], b"$3\r\none\r\n"),
                inline(b"PING\r\n", b"+PONG\r\n"),
                inline(b"NOPE one\r\n", UNKNOWN_ERROR),
                command(&[b"SET", b"mixed", b"second"], OK),
                inline(b"GET mixed\r\n", b"$6\r\nsecond\r\n"),
                inline(b"DEL mixed\r\n", b":1\r\n"),
                command(&[b"GET", b"mixed"], MISSING),
            ],
        );
    });
}

#[test]
fn values_like_requests() {
    let array = b"\r\n*2\r\n$3\r\nDEL\r\n$4\r\nkept\r\n";
    let inline = b"\r\nDEL kept\r\nPING\r\n";
    on_connection(|connection| {
        pipeline(
            connection,
            vec![
                command(&[b"SET", b"kept", b"value"], OK),
                command(&[b"SET", b"like-array", array], OK),
                ping(b"after array"),
                command(&[b"SET", b"like-inline", inline], OK),
                ping(b"after inline"),
                command(&[b"GET", b"like-array"], &bulk(array)),
                command(&[b"GET", b"like-inline"], &bulk(inline)),
                command(&[b"GET", b"kept"], b"$5\r\nvalue\r\n"),
            ],
        );
    });
}

#[test]
fn many_pings() {
    on_connection(|connection| {
        let commands = (0..10_000).map(|number| ping(format!("{number}").as_bytes()));
        long_pipeline(connection, commands.collect());
    });
}

#[test]
fn many_sets_then_gets() {
    let sets = (0..2000).map(|number| {
        let key = format!("many-{number}");
        command(
            &[b"SET", key.as_bytes(), format!("{number}").as_bytes()],
            OK,
        )
    });
    let gets = (0..2000).map(|number| {
        let key = format!("many-{number}");
        command(
            &[b"GET", key.as_bytes()],
            &bulk(format!("{number}").as_bytes()),
        )
    });
    on_connection(|connection| long_pipeline(connection, sets.chain(gets).collect()));
}

#[test]
fn commands_of_many_lengths() {
    let commands = (0..1500).flat_map(|number| {
        let key = format!("length-{number}");
        let length = number * 7 % 199;
        let value: Vec<u8> = format!("{number} ").bytes().cycle().take(length).collect();
        [
            command(&[b"SET", key.as_bytes(), &value], OK),
            command(&[b"GET", key.as_bytes()], &bulk(&value)),
        ]
    });
    on_connection(|connection| long_pipeline(connection, commands.collect()));
}

#[test]
fn two_connections_at_the_same_time() {
    let run = |name: &str| {
        on_connection(|connection| {
            for round in 0..10 {
                let commands = (0..500)
                    .map(|number| ping(format!("{name}-{round}-{number}").as_bytes()))
                    .collect();
                long_pipeline(connection, commands);
            }
        });
    };
    scope(|scope| {
        for name in ["first", "second"] {
            let run = &run;
            Builder::new()
                .name(format!("{name} connection"))
                .spawn_scoped(scope, move || run(name))
                .unwrap();
        }
    });
}

#[test]
fn second_pipeline_after_the_first() {
    on_connection(|connection| {
        pipeline(
            connection,
            vec![
                command(&[b"SET", b"again", b"one"], OK),
                ping(b"first"),
                command(&[b"GET", b"again"], b"$3\r\none\r\n"),
            ],
        );
        pipeline(
            connection,
            vec![
                command(&[b"GET", b"again"], b"$3\r\none\r\n"),
                command(&[b"DEL", b"again"], b":1\r\n"),
                ping(b"second"),
                command(&[b"GET", b"again"], MISSING),
            ],
        );
    });
}
