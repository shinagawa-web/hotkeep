use std::thread::{scope, sleep};
use std::time::Duration;
use support::{
    Connection, MISSING, OK, bulk, exchange, get, on_connection, on_connections, request, set,
    then_disconnect, then_reset, until_closed,
};

type Step<'a> = (&'a str, &'a [u8]);

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const BAD_CONDITION: &[u8] =
    b"-EXECABORT Transaction discarded because of: invalid check condition syntax\r\n";
const NO_MULTI: &[u8] = b"-ERR EXEC without MULTI\r\n";
const NESTED: &[u8] = b"-ERR Command 'multi' not allowed inside a transaction\r\n";
const MULTI_COUNT: &[u8] = b"-ERR wrong number of arguments for 'multi' command\r\n";
const GET_COUNT: &[u8] = b"-ERR wrong number of arguments for 'get' command\r\n";
const SET_COUNT: &[u8] = b"-ERR wrong number of arguments for 'set' command\r\n";
const UNKNOWN: &[u8] = b"-ERR unknown command 'NOPE', with args beginning with: 'one' \r\n";
const CLIENTS: usize = 8;
const ROUNDS: usize = 100;
const START: usize = 1_000_000;
const MB: usize = 1024 * 1024;

fn command(line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    request(&words)
}

fn run(connection: &mut Connection, line: &str, reply: &[u8]) {
    exchange(connection, &command(line), reply);
}

fn run_one_by_one(connection: &mut Connection, steps: &[Step]) {
    for (line, reply) in steps {
        run(connection, line, reply);
    }
}

fn run_together(connection: &mut Connection, steps: &[Step]) {
    let requests: Vec<_> = steps.iter().map(|(line, _)| command(line)).collect();
    let replies: Vec<_> = steps.iter().map(|(_, reply)| *reply).collect();
    exchange(connection, &requests.concat(), &replies.concat());
}

fn check(steps: &[Step]) {
    on_connections(2, |connections| {
        run_one_by_one(&mut connections[0], steps);
        run_together(&mut connections[1], steps);
    });
}

fn check_aborted(key: &str, wrong: &str, error: &[u8]) {
    let set_before = format!("SET {key} before");
    let set_inside = format!("SET {key} inside");
    let get_after = format!("GET {key}");
    for position in 1..=3 {
        let mut steps = vec![
            ("MULTI", OK),
            (set_inside.as_str(), QUEUED),
            ("PING", QUEUED),
            ("EXEC", ABORTED),
            (get_after.as_str(), b"$6\r\nbefore\r\n"),
            ("EXEC", NO_MULTI),
            ("MULTI", OK),
            (get_after.as_str(), QUEUED),
            ("EXEC", b"*1\r\n$6\r\nbefore\r\n"),
        ];
        steps.insert(position, (wrong, error));
        steps.insert(0, (set_before.as_str(), OK));
        check(&steps);
    }
}

fn check_closed_by(key: &str, malformed: &[u8], error: &[u8]) {
    let start = [
        command("MULTI"),
        command(&format!("SET {key} inside")),
        malformed.to_vec(),
    ];
    let end = [OK, QUEUED, error].concat();
    on_connection(|connection| set(connection, key.as_bytes(), b"before"));
    until_closed(|connection| {
        run(connection, "MULTI", OK);
        run(connection, &format!("SET {key} inside"), QUEUED);
        exchange(connection, malformed, error);
    });
    until_closed(|connection| exchange(connection, &start.concat(), &end));
    on_connection(|connection| get(connection, key.as_bytes(), b"$6\r\nbefore\r\n"));
}

fn read_until_end(connection: &mut Connection) -> Vec<u8> {
    let end = bulk(b"end of hello");
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
    reply.truncate(reply.len() - end.len());
    reply
}

fn hello_3(connection: &mut Connection) {
    connection.send(&command("HELLO 3"));
    connection.send(&request(&[b"PING", b"end of hello"]));
    let reply = read_until_end(connection);
    assert!(
        reply.starts_with(b"%"),
        "HELLO 3 was answered \"{}\"",
        reply.escape_ascii()
    );
}

fn check_hello_inside(connection: &mut Connection, version: &str, start: &[u8], end: &[u8]) {
    run(connection, "MULTI", OK);
    run(connection, "GET hello-inside", QUEUED);
    run(connection, &format!("HELLO {version}"), QUEUED);
    run(connection, "GET hello-inside", QUEUED);
    let last = request(&[b"ECHO", b"end of hello"]);
    exchange(connection, &last, QUEUED);
    connection.send(&command("EXEC"));
    let reply = read_until_end(connection);
    assert!(
        reply.starts_with(start) && reply.ends_with(end),
        "EXEC was answered \"{}\"",
        reply.escape_ascii()
    );
    run(connection, "GET hello-inside", end);
}

fn number(digits: &[u8]) -> usize {
    str::from_utf8(digits).unwrap().parse().unwrap()
}

fn check_pairs(name: &str, send: fn(&mut Connection, &[Step])) {
    let (first, second) = (format!("{name}-1"), format!("{name}-2"));
    let read = [
        command("MULTI"),
        command(&format!("GET {first}")),
        command(&format!("GET {second}")),
        command("EXEC"),
    ]
    .concat();
    let queued = [OK, QUEUED, QUEUED].concat();
    on_connections(CLIENTS * 2, |connections| {
        run(&mut connections[0], &format!("SET {first} {START}"), OK);
        run(&mut connections[0], &format!("SET {second} {START}"), OK);
        let (writers, readers) = connections.split_at_mut(CLIENTS);
        scope(|scope| {
            for (client, writer) in writers.iter_mut().enumerate() {
                let (first, second) = (&first, &second);
                scope.spawn(move || {
                    for round in 0..ROUNDS {
                        let value = START + client * ROUNDS + round;
                        let both =
                            format!("*3\r\n+OK\r\n+OK\r\n*2\r\n$7\r\n{value}\r\n$7\r\n{value}\r\n");
                        send(
                            writer,
                            &[
                                ("MULTI", OK),
                                (&format!("SET {first} {value}"), QUEUED),
                                (&format!("SET {second} {value}"), QUEUED),
                                (&format!("MGET {first} {second}"), QUEUED),
                                ("EXEC", both.as_bytes()),
                            ],
                        );
                    }
                });
            }
            for reader in readers {
                scope.spawn(|| {
                    for _ in 0..ROUNDS {
                        exchange(reader, &read, &queued);
                        reader.expect_reply(b"*2\r\n");
                        let one = reader.receive_exactly(13);
                        let other = reader.receive_exactly(13);
                        assert_eq!(
                            one.escape_ascii().to_string(),
                            other.escape_ascii().to_string()
                        );
                    }
                });
            }
        });
    });
}

#[test]
fn one_command() {
    on_connection(|connection| {
        exchange(connection, b"*1\r\n$5\r\nMULTI\r\n", b"+OK\r\n");
        exchange(
            connection,
            b"*3\r\n$3\r\nSET\r\n$3\r\none\r\n$5\r\nvalue\r\n",
            b"+QUEUED\r\n",
        );
        exchange(connection, b"*1\r\n$4\r\nEXEC\r\n", b"*1\r\n+OK\r\n");
        get(connection, b"one", b"$5\r\nvalue\r\n");
    });
}

#[test]
fn several_commands() {
    check(&[
        ("MULTI", OK),
        ("SET several 41", QUEUED),
        ("GET several", QUEUED),
        ("INCR several", QUEUED),
        ("GET several", QUEUED),
        ("DEL several", QUEUED),
        ("GET several", QUEUED),
        (
            "EXEC",
            b"*6\r\n+OK\r\n$2\r\n41\r\n:42\r\n$2\r\n42\r\n:1\r\n$-1\r\n",
        ),
        ("GET several", MISSING),
    ]);
}

#[test]
fn every_kind_of_reply() {
    check(&[
        ("MULTI", OK),
        ("PING", QUEUED),
        ("PING text", QUEUED),
        ("ECHO text", QUEUED),
        ("SET kinds 5 EX 100", QUEUED),
        ("SET kinds 6 NX", QUEUED),
        ("TTL kinds", QUEUED),
        ("EXPIRE kinds 200", QUEUED),
        ("TTL kinds", QUEUED),
        ("DECR kinds", QUEUED),
        ("EXISTS kinds kinds kinds-missing", QUEUED),
        ("MGET kinds kinds-missing", QUEUED),
        ("DEL kinds kinds-missing", QUEUED),
        ("TTL kinds", QUEUED),
        (
            "EXEC",
            b"*13\r\n+PONG\r\n$4\r\ntext\r\n$4\r\ntext\r\n+OK\r\n$-1\r\n:100\r\n:1\r\n:200\r\n\
              :4\r\n:2\r\n*2\r\n$1\r\n4\r\n$-1\r\n:1\r\n:-2\r\n",
        ),
    ]);
}

#[test]
fn empty() {
    check(&[
        ("MULTI", OK),
        ("EXEC", b"*0\r\n"),
        ("MULTI", OK),
        ("EXEC", b"*0\r\n"),
        ("PING", b"+PONG\r\n"),
    ]);
}

#[test]
fn one_transaction_after_another() {
    check(&[
        ("SET another 1", OK),
        ("MULTI", OK),
        ("INCR another", QUEUED),
        ("EXEC", b"*1\r\n:2\r\n"),
        ("INCR another", b":3\r\n"),
        ("MULTI", OK),
        ("INCR another", QUEUED),
        ("INCR another", QUEUED),
        ("EXEC", b"*2\r\n:4\r\n:5\r\n"),
        ("GET another", b"$1\r\n5\r\n"),
    ]);
}

#[test]
fn commands_that_fail_while_they_run() {
    check(&[
        ("SET fail text", OK),
        ("MULTI", OK),
        ("INCR fail", QUEUED),
        ("SET fail 5", QUEUED),
        ("SET fail 6 WRONG", QUEUED),
        ("INCR fail", QUEUED),
        ("SET fail 7 EX 0", QUEUED),
        ("EXPIRE fail soon", QUEUED),
        ("PING one two", QUEUED),
        (
            "EXEC",
            b"*7\r\n-ERR value is not an integer or out of range\r\n+OK\r\n-ERR syntax error\r\n:6\r\n\
              -ERR invalid expire time in 'set' command\r\n\
              -ERR value is not an integer or out of range\r\n\
              -ERR wrong number of arguments for 'ping' command\r\n",
        ),
        ("GET fail", b"$1\r\n6\r\n"),
        ("EXEC", NO_MULTI),
    ]);
}

#[test]
fn unknown_command_inside() {
    check_aborted("unknown", "NOPE one", UNKNOWN);
}

#[test]
fn wrong_number_of_arguments_inside() {
    check_aborted("wrong-get", "GET", GET_COUNT);
    check_aborted("wrong-set", "SET wrong-set", SET_COUNT);
}

#[test]
fn several_errors_inside() {
    check(&[
        ("MULTI", OK),
        ("NOPE one", UNKNOWN),
        ("GET", GET_COUNT),
        ("SET errors value", QUEUED),
        ("SET errors", SET_COUNT),
        ("EXEC", ABORTED),
        ("GET errors", MISSING),
    ]);
}

#[test]
fn errors_before_multi_do_not_count() {
    check(&[
        ("NOPE one", UNKNOWN),
        ("GET", GET_COUNT),
        ("MULTI", OK),
        ("PING", QUEUED),
        ("EXEC", b"*1\r\n+PONG\r\n"),
    ]);
}

#[test]
fn exec_without_multi() {
    check(&[
        ("EXEC", NO_MULTI),
        ("EXEC", NO_MULTI),
        ("SET without value", OK),
        ("EXEC", NO_MULTI),
        ("GET without", b"$5\r\nvalue\r\n"),
        ("MULTI", OK),
        ("EXEC", b"*0\r\n"),
        ("EXEC", NO_MULTI),
    ]);
}

#[test]
fn multi_inside_multi() {
    check_aborted("nested", "MULTI", NESTED);
}

#[test]
fn multi_with_arguments() {
    check(&[
        ("MULTI one", MULTI_COUNT),
        ("EXEC", NO_MULTI),
        ("MULTI one two", MULTI_COUNT),
        ("PING", b"+PONG\r\n"),
    ]);
    check_aborted("multi-arguments", "MULTI one", MULTI_COUNT);
}

#[test]
fn exec_with_arguments() {
    check(&[
        ("EXEC one", NO_MULTI),
        ("EXEC one two", NO_MULTI),
        ("MULTI", OK),
        ("SET exec-arguments value", QUEUED),
        ("EXEC one", BAD_CONDITION),
        ("GET exec-arguments", MISSING),
        ("EXEC", NO_MULTI),
        ("MULTI", OK),
        ("NOPE one", UNKNOWN),
        ("EXEC one", ABORTED),
        ("EXEC", NO_MULTI),
    ]);
}

#[test]
fn lower_and_mixed_case() {
    check(&[
        ("multi", OK),
        ("set letters 1", QUEUED),
        ("iNcR letters", QUEUED),
        ("exec", b"*2\r\n+OK\r\n:2\r\n"),
        ("MuLtI", OK),
        ("mUlTi", NESTED),
        ("eXeC", ABORTED),
        ("Exec", NO_MULTI),
    ]);
}

#[test]
fn inline() {
    let steps: [(&[u8], &[u8]); 10] = [
        (b"MULTI\r\n", OK),
        (b"SET inline 'a value'\r\n", QUEUED),
        (b"\r\n", b""),
        (b"*0\r\n", b""),
        (b"get inline\n", QUEUED),
        (b"*1\r\n$4\r\nPING\r\n", QUEUED),
        (b"exec\r\n", b"*3\r\n+OK\r\n$7\r\na value\r\n+PONG\r\n"),
        (b"Exec\n", NO_MULTI),
        (b"multi one\r\n", MULTI_COUNT),
        (b"MULTI\r\nEXEC\r\n", b"+OK\r\n*0\r\n"),
    ];
    let (requests, replies): (Vec<_>, Vec<_>) = steps.into_iter().unzip();
    on_connection(|connection| {
        for (request, reply) in steps {
            exchange(connection, request, reply);
        }
        exchange(connection, &requests.concat(), &replies.concat());
    });
}

#[test]
fn one_byte_at_a_time() {
    let steps = ["MULTI", "SET bytes value", "GET bytes", "EXEC"].map(command);
    on_connection(|connection| {
        for byte in steps.concat() {
            connection.send(&[byte]);
        }
        connection.expect_reply(b"+OK\r\n+QUEUED\r\n+QUEUED\r\n*2\r\n+OK\r\n$5\r\nvalue\r\n");
    });
}

#[test]
fn binary_keys_and_values() {
    let key = b"binary\0\r\n\xff";
    let value = b"\r\n*1\r\n$4\r\nEXEC\r\n\0\xfe";
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        exchange(connection, &request(&[b"SET", key, value]), QUEUED);
        exchange(connection, &request(&[b"GET", key]), QUEUED);
        let reply = [b"*2\r\n+OK\r\n", bulk(value).as_slice()].concat();
        run(connection, "EXEC", &reply);
    });
}

#[test]
fn hello_inside() {
    on_connection(|connection| {
        check_hello_inside(connection, "3", b"*4\r\n$-1\r\n%", b"_\r\n");
        check_hello_inside(connection, "2", b"*4\r\n_\r\n*", MISSING);
    });
}

#[test]
fn refused_hello_inside() {
    check(&[
        ("MULTI", OK),
        ("HELLO 4", QUEUED),
        ("GET refused-hello", QUEUED),
        (
            "EXEC",
            b"*2\r\n-NOPROTO unsupported protocol version\r\n$-1\r\n",
        ),
    ]);
}

#[test]
fn replies_after_hello_3() {
    on_connections(2, |connections| {
        let steps: [Step; 14] = [
            ("SET three text", OK),
            ("MULTI", OK),
            ("GET three-missing", QUEUED),
            ("MGET three three-missing", QUEUED),
            ("SET three 1 NX", QUEUED),
            ("INCR three", QUEUED),
            (
                "EXEC",
                b"*4\r\n_\r\n*2\r\n$4\r\ntext\r\n_\r\n_\r\n\
                  -ERR value is not an integer or out of range\r\n",
            ),
            ("MULTI", OK),
            ("EXEC", b"*0\r\n"),
            ("MULTI", OK),
            ("NOPE one", UNKNOWN),
            ("EXEC", ABORTED),
            ("EXEC", NO_MULTI),
            ("GET three-missing", b"_\r\n"),
        ];
        for connection in connections.iter_mut() {
            hello_3(connection);
        }
        run_one_by_one(&mut connections[0], &steps);
        run_together(&mut connections[1], &steps);
    });
}

#[test]
fn malformed_input_inside() {
    check_closed_by(
        "malformed-count",
        b"*x\r\n*1\r\n$4\r\nEXEC\r\n",
        b"-ERR Protocol error: invalid multibulk length\r\n",
    );
    check_closed_by(
        "malformed-length",
        b"*1\r\n$x\r\nEXEC\r\n",
        b"-ERR Protocol error: invalid bulk length\r\n",
    );
    check_closed_by(
        "malformed-quotes",
        b"GET \"one\r\n",
        b"-ERR Protocol error: unbalanced quotes in request\r\n",
    );
}

#[test]
fn nothing_is_visible_before_exec() {
    on_connections(2, |connections| {
        let [inside, outside] = connections else {
            unreachable!()
        };
        run(outside, "SET visible-deleted value", OK);
        run(inside, "MULTI", OK);
        run(inside, "SET visible-set value", QUEUED);
        run(outside, "GET visible-set", MISSING);
        run(inside, "DEL visible-deleted", QUEUED);
        run(outside, "GET visible-deleted", b"$5\r\nvalue\r\n");
        run(inside, "INCR visible-number", QUEUED);
        run(outside, "SET visible-number 7", OK);
        run(inside, "EXEC", b"*3\r\n+OK\r\n:1\r\n:8\r\n");
        run(outside, "GET visible-set", b"$5\r\nvalue\r\n");
        run(outside, "GET visible-deleted", MISSING);
        run(outside, "GET visible-number", b"$1\r\n8\r\n");
    });
}

#[test]
fn two_open_transactions() {
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        run(first, "MULTI", OK);
        run(second, "EXEC", NO_MULTI);
        run(second, "MULTI", OK);
        run(first, "SET open first", QUEUED);
        run(second, "GET open", QUEUED);
        run(second, "SET open second", QUEUED);
        run(first, "GET open", QUEUED);
        run(second, "NOPE one", UNKNOWN);
        run(first, "EXEC", b"*2\r\n+OK\r\n$5\r\nfirst\r\n");
        run(second, "EXEC", ABORTED);
        run(first, "GET open", b"$5\r\nfirst\r\n");
    });
}

#[test]
fn time_runs_from_exec() {
    on_connection(|connection| {
        run(connection, "SET time-old value PX 100", OK);
        run(connection, "MULTI", OK);
        run(connection, "GET time-old", QUEUED);
        run(connection, "SET time-new value PX 500", QUEUED);
        run(connection, "GET time-new", QUEUED);
        sleep(Duration::from_millis(600));
        run(connection, "EXEC", b"*3\r\n$-1\r\n+OK\r\n$5\r\nvalue\r\n");
    });
}

#[test]
fn closed_before_exec() {
    let start = [command("MULTI"), command("SET closed value")].concat();
    let queued = [OK, QUEUED].concat();
    let cut = b"*1\r\n$4\r\nEXEC\r";
    until_closed(|connection| {
        exchange(connection, &start, &queued);
        connection.finish_sending();
    });
    until_closed(|connection| {
        exchange(connection, &start, &queued);
        connection.send(cut);
        connection.finish_sending();
    });
    then_disconnect(|connection| exchange(connection, &start, &queued));
    then_disconnect(|connection| connection.send(&start));
    then_reset(|connection| connection.send(&start));
    on_connection(|connection| {
        get(connection, b"closed", MISSING);
        connection.expect_nothing_more();
        get(connection, b"closed", MISSING);
        run(connection, "EXEC", NO_MULTI);
    });
}

#[test]
fn pairs_agree_when_sent_together() {
    check_pairs("pairs-together", run_together);
}

#[test]
fn pairs_agree_when_sent_one_by_one() {
    check_pairs("pairs-one-by-one", run_one_by_one);
}

#[test]
fn numbers_of_one_transaction_follow_each_other() {
    let step = command("INCR follow");
    let steps = [command("MULTI"), step.repeat(5), command("EXEC")].concat();
    let queued = [OK, &QUEUED.repeat(5), b"*5\r\n"].concat();
    on_connections(CLIENTS * 2, |connections| {
        run(&mut connections[0], &format!("SET follow {START}"), OK);
        let (inside, outside) = connections.split_at_mut(CLIENTS);
        scope(|scope| {
            for connection in inside {
                scope.spawn(|| {
                    for _ in 0..ROUNDS {
                        exchange(connection, &steps, &queued);
                        let replies = connection.receive_exactly(50);
                        let first = number(&replies[1..8]);
                        let expected: String = (first..first + 5)
                            .map(|number| format!(":{number}\r\n"))
                            .collect();
                        assert_eq!(String::from_utf8_lossy(&replies), expected);
                    }
                });
            }
            for connection in outside {
                scope.spawn(|| {
                    for _ in 0..ROUNDS {
                        connection.send(&step);
                        connection.receive_exactly(10);
                    }
                });
            }
        });
        let total = START + CLIENTS * ROUNDS * 6;
        run(
            &mut connections[0],
            "GET follow",
            &bulk(total.to_string().as_bytes()),
        );
    });
}

#[test]
fn large_values() {
    let values: Vec<_> = (b'a'..=b'd').map(|byte| vec![byte; MB]).collect();
    let key = |number: usize| format!("large-{number}").into_bytes();
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        for (number, value) in values.iter().enumerate() {
            exchange(connection, &request(&[b"SET", &key(number), value]), QUEUED);
        }
        for number in 0..values.len() {
            exchange(connection, &request(&[b"GET", &key(number)]), QUEUED);
        }
        run(
            connection,
            "EXEC",
            &[b"*8\r\n", OK.repeat(4).as_slice()].concat(),
        );
        for value in &values {
            connection.expect_reply(&bulk(value));
        }
    });
}

#[test]
fn many_commands() {
    const COUNT: usize = 10_000;
    let steps = [
        command("MULTI"),
        command("INCR many").repeat(COUNT),
        command("EXEC"),
    ];
    let numbers: String = (1..=COUNT).map(|number| format!(":{number}\r\n")).collect();
    let replies = [OK, &QUEUED.repeat(COUNT), b"*10000\r\n", numbers.as_bytes()];
    on_connection(|connection| {
        exchange(connection, &steps.concat(), &replies.concat());
        run(connection, "GET many", b"$5\r\n10000\r\n");
    });
}
