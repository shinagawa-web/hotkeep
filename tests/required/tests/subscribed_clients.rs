use support::{
    Connection, MISSING, OK, array, bulk, check, expect_members, on_connection, on_connections,
    run, until_closed,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const TWO: &[u8] = b":2\r\n";
const NULL: &[u8] = b"_\r\n";
const PONG: &[u8] = b"+PONG\r\n";
const RESET: &[u8] = b"+RESET\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const EMPTY: &[u8] = b"*0\r\n";
const PONG_IN_LIST: &[u8] = b"*2\r\n$4\r\npong\r\n$0\r\n\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";

fn refused(name: &str) -> String {
    format!(
        "Can't execute '{name}': only (P|S)SUBSCRIBE / (P|S)UNSUBSCRIBE / PING / QUIT / RESET \
         are allowed in this context\r\n"
    )
}

fn expect_refused(connection: &mut Connection, line: &str, name: &str) {
    run(
        connection,
        line,
        format!("-ERR {}", refused(name)).as_bytes(),
    );
}

fn change(start: &str, kind: &str, channel: &str, count: usize) -> Vec<u8> {
    let mut reply = format!("{start}3\r\n").into_bytes();
    reply.extend(bulk(kind.as_bytes()));
    reply.extend(bulk(channel.as_bytes()));
    reply.extend(format!(":{count}\r\n").bytes());
    reply
}

fn push(words: &[&str]) -> Vec<u8> {
    let mut push = array(words);
    push[0] = b'>';
    push
}

fn hello(connection: &mut Connection, version: usize) {
    let start = if version == 3 { b"%" } else { b"*" };
    run(connection, &format!("HELLO {version}"), start);
    run(connection, "PING end-of-hello", b"");
    let end = bulk(b"end-of-hello");
    let mut received = Vec::new();
    while !received.ends_with(&end) {
        received.extend(connection.receive_exactly(1));
    }
}

fn two_clients(exchanges: impl FnOnce(&mut Connection, &mut Connection)) {
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        exchanges(first, second);
    });
}

#[test]
fn other_commands_are_refused() {
    on_connection(|connection| {
        run(
            connection,
            "SUBSCRIBE refused",
            &change("*", "subscribe", "refused", 1),
        );
        for (line, name) in [
            ("GET key", "get"),
            ("SET key value", "set"),
            ("MULTI", "multi"),
            ("DISCARD", "discard"),
            ("WATCH key", "watch"),
            ("SELECT 1", "select"),
            ("ECHO word", "echo"),
            ("PUBLISH refused word", "publish"),
            ("PUBSUB NUMPAT", "pubsub|numpat"),
            ("CLIENT ID", "client|id"),
            ("HELLO", "hello"),
            ("HELLO 2", "hello"),
            ("HELLO 3", "hello"),
        ] {
            expect_refused(connection, line, name);
        }
        let exec = format!(
            "-EXECABORT Transaction discarded because of: {}",
            refused("exec")
        );
        run(connection, "EXEC", exec.as_bytes());
    });
}

#[test]
fn mistakes_are_found_before_the_refusal() {
    check(&[
        (
            "SUBSCRIBE mistakes",
            &change("*", "subscribe", "mistakes", 1),
        ),
        (
            "GET",
            b"-ERR wrong number of arguments for 'get' command\r\n",
        ),
        (
            "NOSUCH",
            b"-ERR unknown command 'NOSUCH', with args beginning with: \r\n",
        ),
        (
            "PING a b",
            b"-ERR wrong number of arguments for 'ping' command\r\n",
        ),
        (
            "SUBSCRIBE",
            b"-ERR wrong number of arguments for 'subscribe' command\r\n",
        ),
        ("PING", PONG_IN_LIST),
    ]);
}

#[test]
fn ping_answers_with_a_list() {
    check(&[
        ("PING", PONG),
        ("PING word", b"$4\r\nword\r\n"),
        ("SUBSCRIBE ping", &change("*", "subscribe", "ping", 1)),
        ("PING", PONG_IN_LIST),
        ("PING word", &array(&["pong", "word"])),
        ("UNSUBSCRIBE ping", &change("*", "unsubscribe", "ping", 0)),
        ("PING", PONG),
        ("PING word", b"$4\r\nword\r\n"),
    ]);
}

#[test]
fn quit_closes_the_connection() {
    until_closed(|connection| {
        run(
            connection,
            "SUBSCRIBE quit",
            &change("*", "subscribe", "quit", 1),
        );
        run(connection, "QUIT", OK);
    });
    until_closed(|connection| {
        hello(connection, 3);
        run(
            connection,
            "SUBSCRIBE quit",
            &change(">", "subscribe", "quit", 1),
        );
        run(connection, "QUIT", OK);
    });
}

#[test]
fn reset_ends_the_subscriptions_and_resp3() {
    two_clients(|first, second| {
        run(
            first,
            "SUBSCRIBE reset",
            &change("*", "subscribe", "reset", 1),
        );
        run(
            first,
            "PSUBSCRIBE rese?",
            &change("*", "psubscribe", "rese?", 2),
        );
        run(
            second,
            "PUBSUB NUMSUB reset",
            b"*2\r\n$5\r\nreset\r\n:1\r\n",
        );
        run(first, "RESET", RESET);
        run(
            second,
            "PUBSUB NUMSUB reset",
            b"*2\r\n$5\r\nreset\r\n:0\r\n",
        );
        run(second, "PUBLISH reset word", ZERO);
        run(first, "GET missing", MISSING);
        run(first, "PING", PONG);
    });
    two_clients(|first, second| {
        hello(first, 3);
        run(
            first,
            "SUBSCRIBE back",
            &change(">", "subscribe", "back", 1),
        );
        run(first, "RESET", RESET);
        run(second, "PUBLISH back word", ZERO);
        run(
            first,
            "SUBSCRIBE back",
            &change("*", "subscribe", "back", 1),
        );
        expect_refused(first, "GET missing", "get");
    });
}

#[test]
fn the_last_unsubscribe_allows_all_commands() {
    on_connection(|connection| {
        for (line, kind, name, count) in [
            ("SUBSCRIBE last-1", "subscribe", "last-1", 1),
            ("SUBSCRIBE last-2", "subscribe", "last-2", 2),
            ("PSUBSCRIBE last-?", "psubscribe", "last-?", 3),
            ("UNSUBSCRIBE last-1", "unsubscribe", "last-1", 2),
            ("UNSUBSCRIBE", "unsubscribe", "last-2", 1),
        ] {
            run(connection, line, &change("*", kind, name, count));
            expect_refused(connection, "GET missing", "get");
        }
        run(
            connection,
            "PUNSUBSCRIBE",
            &change("*", "punsubscribe", "last-?", 0),
        );
        run(connection, "GET missing", MISSING);
        run(connection, "MULTI", OK);
        run(connection, "EXEC", EMPTY);
    });
}

#[test]
fn resp3_replies_are_pushes() {
    on_connection(|connection| {
        hello(connection, 3);
        for (line, kind, name, count) in [
            ("SUBSCRIBE push", "subscribe", "push", 1),
            ("SUBSCRIBE push", "subscribe", "push", 1),
            ("PSUBSCRIBE pus?", "psubscribe", "pus?", 2),
            ("UNSUBSCRIBE never", "unsubscribe", "never", 2),
            ("UNSUBSCRIBE", "unsubscribe", "push", 1),
            ("PUNSUBSCRIBE", "punsubscribe", "pus?", 0),
        ] {
            run(connection, line, &change(">", kind, name, count));
        }
        for (line, kind) in [
            ("UNSUBSCRIBE", &b"unsubscribe"[..]),
            ("PUNSUBSCRIBE", b"punsubscribe"),
        ] {
            run(
                connection,
                line,
                &[b">3\r\n", &bulk(kind)[..], NULL, ZERO].concat(),
            );
        }
    });
}

#[test]
fn resp3_allows_other_commands() {
    on_connection(|connection| {
        hello(connection, 3);
        run(
            connection,
            "SUBSCRIBE allowed",
            &change(">", "subscribe", "allowed", 1),
        );
        for (line, reply) in [
            ("GET allowed", NULL),
            ("SET allowed value", OK),
            ("GET allowed", b"$5\r\nvalue\r\n"),
            ("PING", PONG),
            ("PING word", b"$4\r\nword\r\n"),
            ("MULTI", OK),
            ("GET allowed", QUEUED),
            ("EXEC", b"*1\r\n$5\r\nvalue\r\n"),
            ("PUBSUB NUMSUB allowed", b"*2\r\n$7\r\nallowed\r\n:1\r\n"),
        ] {
            run(connection, line, reply);
        }
    });
}

#[test]
fn resp3_messages_arrive_between_replies() {
    two_clients(|first, second| {
        hello(first, 3);
        run(
            first,
            "SUBSCRIBE between",
            &change(">", "subscribe", "between", 1),
        );
        run(first, "SET between value", OK);
        run(second, "PUBLISH between one", ONE);
        first.expect_reply(&push(&["message", "between", "one"]));
        run(first, "MULTI", OK);
        run(second, "PUBLISH between two", ONE);
        first.expect_reply(&push(&["message", "between", "two"]));
        run(first, "GET between", QUEUED);
        run(first, "EXEC", b"*1\r\n$5\r\nvalue\r\n");
        run(
            first,
            "PSUBSCRIBE betwee?",
            &change(">", "psubscribe", "betwee?", 2),
        );
        run(
            first,
            "UNSUBSCRIBE",
            &change(">", "unsubscribe", "between", 1),
        );
        run(second, "PUBLISH between three", ONE);
        first.expect_reply(&push(&["pmessage", "betwee?", "between", "three"]));
        run(first, "GET between", b"$5\r\nvalue\r\n");
    });
}

#[test]
fn hello_keeps_the_subscriptions() {
    two_clients(|first, second| {
        hello(first, 3);
        run(
            first,
            "SUBSCRIBE hello",
            &change(">", "subscribe", "hello", 1),
        );
        hello(first, 3);
        run(second, "PUBLISH hello one", ONE);
        first.expect_reply(&push(&["message", "hello", "one"]));
        hello(first, 2);
        run(second, "PUBLISH hello two", ONE);
        first.expect_reply(&array(&["message", "hello", "two"]));
        run(first, "PING", PONG_IN_LIST);
        expect_refused(first, "GET missing", "get");
        expect_refused(first, "HELLO 3", "hello");
        run(
            first,
            "UNSUBSCRIBE",
            &change("*", "unsubscribe", "hello", 0),
        );
        run(first, "GET missing", MISSING);
    });
}

#[test]
fn a_client_receives_its_own_messages() {
    on_connection(|connection| {
        hello(connection, 3);
        run(
            connection,
            "SUBSCRIBE own",
            &change(">", "subscribe", "own", 1),
        );
        let message = push(&["message", "own", "word"]);
        run(connection, "PUBLISH own word", &[ONE, &message].concat());
        run(
            connection,
            "PSUBSCRIBE ow?",
            &change(">", "psubscribe", "ow?", 2),
        );
        let by_pattern = push(&["pmessage", "ow?", "own", "word"]);
        run(
            connection,
            "PUBLISH own word",
            &[TWO, &message, &by_pattern].concat(),
        );
        run(connection, "PING", PONG);
    });
}

#[test]
fn exec_with_subscriptions() {
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        for line in [
            "SUBSCRIBE exec-1 exec-2",
            "GET missing",
            "PING",
            "UNSUBSCRIBE exec-1",
        ] {
            run(connection, line, QUEUED);
        }
        let replies = [
            b"*4\r\n",
            &change("*", "subscribe", "exec-1", 1)[..],
            &change("*", "subscribe", "exec-2", 2),
            MISSING,
            PONG_IN_LIST,
            &change("*", "unsubscribe", "exec-1", 1),
        ];
        run(connection, "EXEC", &replies.concat());
        expect_refused(connection, "GET missing", "get");
        run(
            connection,
            "UNSUBSCRIBE",
            &change("*", "unsubscribe", "exec-2", 0),
        );
        run(connection, "GET missing", MISSING);
    });
}

#[test]
fn resp3_exec_with_subscriptions() {
    on_connection(|connection| {
        hello(connection, 3);
        run(connection, "MULTI", OK);
        for line in [
            "SUBSCRIBE exec-3",
            "PUBLISH exec-3 word",
            "GET missing",
            "UNSUBSCRIBE exec-3",
        ] {
            run(connection, line, QUEUED);
        }
        let replies = [
            b"*4\r\n",
            &change(">", "subscribe", "exec-3", 1)[..],
            ONE,
            NULL,
            &change(">", "unsubscribe", "exec-3", 0),
            &push(&["message", "exec-3", "word"]),
        ];
        run(connection, "EXEC", &replies.concat());
        run(connection, "GET missing", NULL);
    });
}

#[test]
fn subscribe_that_never_runs() {
    two_clients(|first, second| {
        run(first, "MULTI", OK);
        run(first, "SUBSCRIBE never-runs", QUEUED);
        run(second, "PUBLISH never-runs word", ZERO);
        run(first, "DISCARD", OK);
        run(first, "MULTI", OK);
        run(first, "SUBSCRIBE never-runs", QUEUED);
        run(
            first,
            "SUBSCRIBE",
            b"-ERR wrong number of arguments for 'subscribe' command\r\n",
        );
        run(first, "EXEC", ABORTED);
        run(second, "PUBLISH never-runs word", ZERO);
        run(first, "GET missing", MISSING);
    });
}

#[test]
fn channels_with_a_pattern() {
    two_clients(|first, second| {
        for (number, name) in ["listed-1", "listed-2", "listed-ab"].iter().enumerate() {
            run(
                first,
                &format!("SUBSCRIBE {name}"),
                &change("*", "subscribe", name, number + 1),
            );
        }
        run(
            first,
            "PSUBSCRIBE listed-pattern*",
            &change("*", "psubscribe", "listed-pattern*", 4),
        );
        for (pattern, names) in [
            ("listed-*", &["listed-1", "listed-2", "listed-ab"][..]),
            ("listed-?", &["listed-1", "listed-2"]),
            ("listed-[2-9]", &["listed-2"]),
            ("listed-1", &["listed-1"]),
            ("LISTED-*", &[]),
            ("listed", &[]),
        ] {
            run(second, &format!("PUBSUB CHANNELS {pattern}"), b"");
            let start = format!("*{}\r\n", names.len());
            expect_members(second, start.as_bytes(), names);
        }
    });
}

#[test]
fn numsub_counts_the_clients_of_each_name() {
    on_connections(3, |connections| {
        let [first, second, third] = connections else {
            unreachable!()
        };
        run(
            first,
            "SUBSCRIBE sub-1",
            &change("*", "subscribe", "sub-1", 1),
        );
        run(
            first,
            "SUBSCRIBE sub-2",
            &change("*", "subscribe", "sub-2", 2),
        );
        run(
            second,
            "SUBSCRIBE sub-1",
            &change("*", "subscribe", "sub-1", 1),
        );
        run(
            second,
            "PSUBSCRIBE sub-*",
            &change("*", "psubscribe", "sub-*", 2),
        );
        for (line, reply) in [
            ("PUBSUB NUMSUB", "*0\r\n"),
            ("PUBSUB NUMSUB sub-1", "*2\r\n$5\r\nsub-1\r\n:2\r\n"),
            ("PUBSUB numsub sub-*", "*2\r\n$5\r\nsub-*\r\n:0\r\n"),
            (
                "PUBSUB NUMSUB sub-2 sub-3 sub-1 sub-2",
                "*8\r\n$5\r\nsub-2\r\n:1\r\n$5\r\nsub-3\r\n:0\r\n\
                 $5\r\nsub-1\r\n:2\r\n$5\r\nsub-2\r\n:1\r\n",
            ),
        ] {
            run(third, line, reply.as_bytes());
        }
    });
}

#[test]
fn errors_of_pubsub() {
    check(&[
        (
            "PUBSUB",
            b"-ERR wrong number of arguments for 'pubsub' command\r\n",
        ),
        (
            "PUBSUB NOPE",
            b"-ERR unknown subcommand 'NOPE'. Try PUBSUB HELP.\r\n",
        ),
        (
            "pubsub nope a b",
            b"-ERR unknown subcommand 'nope'. Try PUBSUB HELP.\r\n",
        ),
        (
            "PUBSUB Channels a b",
            b"-ERR unknown subcommand or wrong number of arguments for 'Channels'. \
              Try PUBSUB HELP.\r\n",
        ),
        (
            "PUBSUB NUMPAT a",
            b"-ERR wrong number of arguments for 'pubsub|numpat' command\r\n",
        ),
        ("MULTI", OK),
        (
            "PUBSUB NOPE",
            b"-ERR unknown subcommand 'NOPE'. Try PUBSUB HELP.\r\n",
        ),
        ("EXEC", ABORTED),
    ]);
}
