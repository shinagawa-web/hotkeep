use support::{
    Connection, OK, array, bulk, on_connection, on_connections, request, run, until_closed,
};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const NOT_IN_EXEC: &[u8] = b"-ERR SSUBSCRIBE isn't allowed for a DENY BLOCKING client\r\n";

fn confirmed(kind: &str, channel: &str, count: usize) -> Vec<u8> {
    let [kind, channel] = [kind, channel].map(|text| bulk(text.as_bytes()));
    let count = format!(":{count}\r\n");
    [b"*3\r\n", &kind[..], &channel, count.as_bytes()].concat()
}

fn message(kind: &str, channel: &str, text: &str) -> Vec<u8> {
    array(&[kind, channel, text])
}

fn pushed(mut reply: Vec<u8>) -> Vec<u8> {
    reply[0] = b'>';
    reply
}

fn refused(command: &str) -> Vec<u8> {
    format!(
        "-ERR Can't execute '{command}': only (P|S)SUBSCRIBE / (P|S)UNSUBSCRIBE / PING / QUIT / \
         RESET are allowed in this context\r\n"
    )
    .into_bytes()
}

fn wrong_number(command: &str) -> Vec<u8> {
    format!("-ERR wrong number of arguments for '{command}' command\r\n").into_bytes()
}

fn hello_3(connection: &mut Connection) {
    let end = bulk(b"end of hello");
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"end of hello"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
}

#[test]
fn a_message_reaches_every_subscriber() {
    on_connections(3, |connections| {
        let [first, second, sender] = connections else {
            unreachable!()
        };
        for subscriber in [&mut *first, &mut *second] {
            let reply = confirmed("ssubscribe", "shard-all", 1);
            run(subscriber, "SSUBSCRIBE shard-all", &reply);
        }
        run(sender, "SPUBLISH shard-all hello", b":2\r\n");
        for subscriber in [first, second] {
            subscriber.expect_reply(&message("smessage", "shard-all", "hello"));
        }
    });
}

#[test]
fn a_message_without_subscribers_reaches_nobody() {
    on_connection(|connection| run(connection, "SPUBLISH shard-nobody hello", b":0\r\n"));
}

#[test]
fn a_channel_named_twice_counts_once() {
    on_connection(|connection| {
        let replies = [
            confirmed("ssubscribe", "shard-twice", 1),
            confirmed("ssubscribe", "shard-other", 2),
            confirmed("ssubscribe", "shard-twice", 2),
        ];
        let line = "SSUBSCRIBE shard-twice shard-other shard-twice";
        run(connection, line, &replies.concat());
    });
}

#[test]
fn unsubscribing_from_named_channels() {
    on_connections(2, |connections| {
        let [subscriber, sender] = connections else {
            unreachable!()
        };
        let replies = [
            confirmed("ssubscribe", "shard-left", 1),
            confirmed("ssubscribe", "shard-kept", 2),
        ];
        let line = "SSUBSCRIBE shard-left shard-kept";
        run(subscriber, line, &replies.concat());
        let replies = [
            confirmed("sunsubscribe", "shard-left", 1),
            confirmed("sunsubscribe", "shard-never", 1),
        ];
        let line = "SUNSUBSCRIBE shard-left shard-never";
        run(subscriber, line, &replies.concat());
        run(sender, "SPUBLISH shard-left hello", b":0\r\n");
        run(sender, "SPUBLISH shard-kept hello", b":1\r\n");
        subscriber.expect_reply(&message("smessage", "shard-kept", "hello"));
    });
}

#[test]
fn unsubscribing_from_all_shard_channels() {
    on_connection(|connection| {
        let none = b"*3\r\n$12\r\nsunsubscribe\r\n$-1\r\n:0\r\n";
        run(connection, "SUNSUBSCRIBE", none);
        let reply = confirmed("ssubscribe", "shard-last", 1);
        run(connection, "SSUBSCRIBE shard-last", &reply);
        let reply = confirmed("sunsubscribe", "shard-last", 0);
        run(connection, "SUNSUBSCRIBE", &reply);
        run(connection, "SUNSUBSCRIBE", none);
        run(connection, "PING", b"+PONG\r\n");
    });
}

#[test]
fn shard_channels_and_channels_are_apart() {
    on_connections(3, |connections| {
        let [sharded, plain, sender] = connections else {
            unreachable!()
        };
        let reply = confirmed("ssubscribe", "shard-apart", 1);
        run(sharded, "SSUBSCRIBE shard-apart", &reply);
        let reply = confirmed("subscribe", "shard-apart", 1);
        run(plain, "SUBSCRIBE shard-apart", &reply);
        let reply = confirmed("psubscribe", "shard-apar*", 2);
        run(plain, "PSUBSCRIBE shard-apar*", &reply);
        run(sender, "SPUBLISH shard-apart one", b":1\r\n");
        sharded.expect_reply(&message("smessage", "shard-apart", "one"));
        run(sender, "PUBLISH shard-apart two", b":2\r\n");
        plain.expect_reply(&message("message", "shard-apart", "two"));
        plain.expect_reply(&array(&["pmessage", "shard-apar*", "shard-apart", "two"]));
    });
}

#[test]
fn both_kinds_are_counted_apart() {
    on_connection(|connection| {
        let reply = confirmed("ssubscribe", "shard-count", 1);
        run(connection, "SSUBSCRIBE shard-count", &reply);
        let reply = confirmed("subscribe", "plain-count", 1);
        run(connection, "SUBSCRIBE plain-count", &reply);
        let reply = confirmed("unsubscribe", "plain-count", 0);
        run(connection, "UNSUBSCRIBE", &reply);
        run(connection, "GET shard-count", &refused("get"));
        let reply = confirmed("sunsubscribe", "shard-count", 0);
        run(connection, "SUNSUBSCRIBE", &reply);
        run(connection, "GET shard-count", b"$-1\r\n");
    });
}

#[test]
fn a_subscribed_resp2_client_may_do_little() {
    on_connection(|connection| {
        let reply = confirmed("ssubscribe", "shard-little", 1);
        run(connection, "SSUBSCRIBE shard-little", &reply);
        run(connection, "PING", &array(&["pong", ""]));
        run(connection, "PING text", &array(&["pong", "text"]));
        for (line, command) in [
            ("GET shard-little", "get"),
            ("SPUBLISH shard-little hello", "spublish"),
            ("PUBLISH shard-little hello", "publish"),
            ("MULTI", "multi"),
            ("HELLO 3", "hello"),
        ] {
            run(connection, line, &refused(command));
        }
    });
}

#[test]
fn reset_ends_the_subscription() {
    on_connections(2, |connections| {
        let [subscriber, sender] = connections else {
            unreachable!()
        };
        let reply = confirmed("ssubscribe", "shard-reset", 1);
        run(subscriber, "SSUBSCRIBE shard-reset", &reply);
        run(subscriber, "RESET", b"+RESET\r\n");
        run(subscriber, "GET shard-reset", b"$-1\r\n");
        run(sender, "SPUBLISH shard-reset hello", b":0\r\n");
    });
}

#[test]
fn quit_closes_a_subscribed_connection() {
    until_closed(|connection| {
        let reply = confirmed("ssubscribe", "shard-quit", 1);
        run(connection, "SSUBSCRIBE shard-quit", &reply);
        run(connection, "QUIT", OK);
    });
}

#[test]
fn resp3_clients_get_pushes_and_go_on() {
    on_connection(|connection| {
        hello_3(connection);
        let reply = pushed(confirmed("ssubscribe", "shard-push", 1));
        run(connection, "SSUBSCRIBE shard-push", &reply);
        run(connection, "GET shard-push", b"_\r\n");
        let push = pushed(message("smessage", "shard-push", "hello"));
        let reply = [b":1\r\n", &push[..]].concat();
        run(connection, "SPUBLISH shard-push hello", &reply);
        let reply = pushed(confirmed("sunsubscribe", "shard-push", 0));
        run(connection, "SUNSUBSCRIBE shard-push", &reply);
        let none = b">3\r\n$12\r\nsunsubscribe\r\n_\r\n:0\r\n";
        run(connection, "SUNSUBSCRIBE", none);
    });
}

#[test]
fn channels_that_have_subscribers() {
    on_connections(2, |connections| {
        let [subscriber, other] = connections else {
            unreachable!()
        };
        run(other, "PUBSUB SHARDCHANNELS shard-shown*", b"*0\r\n");
        let reply = confirmed("ssubscribe", "shard-shown", 1);
        run(subscriber, "SSUBSCRIBE shard-shown", &reply);
        let reply = confirmed("subscribe", "shard-shown-plain", 1);
        run(subscriber, "SUBSCRIBE shard-shown-plain", &reply);
        let line = "PUBSUB SHARDCHANNELS shard-shown*";
        run(other, line, &array(&["shard-shown"]));
        let line = "PUBSUB CHANNELS shard-shown*";
        run(other, line, &array(&["shard-shown-plain"]));
        run(
            other,
            "PUBSUB SHARDCHANNELS a b",
            b"-ERR unknown subcommand or wrong number of arguments for 'SHARDCHANNELS'. \
              Try PUBSUB HELP.\r\n",
        );
    });
}

#[test]
fn numbers_of_subscribers() {
    on_connections(3, |connections| {
        let [first, second, other] = connections else {
            unreachable!()
        };
        for subscriber in [first, second] {
            let reply = confirmed("ssubscribe", "shard-many", 1);
            run(subscriber, "SSUBSCRIBE shard-many", &reply);
        }
        run(other, "PUBSUB SHARDNUMSUB", b"*0\r\n");
        run(
            other,
            "PUBSUB SHARDNUMSUB shard-many shard-few",
            b"*4\r\n$10\r\nshard-many\r\n:2\r\n$9\r\nshard-few\r\n:0\r\n",
        );
        let reply = b"*2\r\n$10\r\nshard-many\r\n:0\r\n";
        run(other, "PUBSUB NUMSUB shard-many", reply);
    });
}

#[test]
fn subscribing_inside_multi_is_refused() {
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        run(connection, "SSUBSCRIBE shard-multi", QUEUED);
        run(connection, "SPUBLISH shard-multi hello", QUEUED);
        run(connection, "SUNSUBSCRIBE shard-multi", QUEUED);
        let left = confirmed("sunsubscribe", "shard-multi", 0);
        let reply = [b"*3\r\n", NOT_IN_EXEC, b":0\r\n", &left].concat();
        run(connection, "EXEC", &reply);
    });
}

#[test]
fn publishing_inside_multi_waits_for_exec() {
    on_connections(2, |connections| {
        let [subscriber, sender] = connections else {
            unreachable!()
        };
        let reply = confirmed("ssubscribe", "shard-exec", 1);
        run(subscriber, "SSUBSCRIBE shard-exec", &reply);
        run(sender, "MULTI", OK);
        run(sender, "SPUBLISH shard-exec hello", QUEUED);
        subscriber.expect_nothing_more();
        run(sender, "EXEC", b"*1\r\n:1\r\n");
        subscriber.expect_reply(&message("smessage", "shard-exec", "hello"));
    });
}

#[test]
fn wrong_numbers_of_arguments() {
    on_connection(|connection| {
        run(connection, "SSUBSCRIBE", &wrong_number("ssubscribe"));
        for line in ["SPUBLISH", "SPUBLISH shard-one", "SPUBLISH a b c"] {
            run(connection, line, &wrong_number("spublish"));
        }
    });
}
