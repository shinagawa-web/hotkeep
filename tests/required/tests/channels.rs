use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, bulk, exchange, on_connection, on_connections, request, run, then_disconnect,
};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const MB: usize = 1024 * 1024;

fn number(value: usize) -> Vec<u8> {
    format!(":{value}\r\n").into_bytes()
}

fn confirmed(kind: &str, name: &[u8], count: usize) -> Vec<u8> {
    let kind = bulk(kind.as_bytes());
    [b"*3\r\n", &kind[..], &bulk(name), &number(count)].concat()
}

fn nothing_left(kind: &str, count: usize) -> Vec<u8> {
    let kind = bulk(kind.as_bytes());
    [b"*3\r\n", &kind[..], b"$-1\r\n", &number(count)].concat()
}

fn message(channel: &[u8], text: &[u8]) -> Vec<u8> {
    request(&[b"message", channel, text])
}

fn pattern_message(pattern: &str, channel: &str, text: &str) -> Vec<u8> {
    request(&[
        b"pmessage",
        pattern.as_bytes(),
        channel.as_bytes(),
        text.as_bytes(),
    ])
}

fn change(connection: &mut Connection, line: &str, counts: &[usize]) {
    let (command, names) = line.split_once(' ').unwrap();
    let kind = command.to_lowercase();
    let names: Vec<_> = names.split(' ').collect();
    assert_eq!(names.len(), counts.len());
    let replies: Vec<_> = names
        .iter()
        .zip(counts)
        .map(|(name, count)| confirmed(&kind, name.as_bytes(), *count))
        .collect();
    run(connection, line, &replies.concat());
}

fn publish(connection: &mut Connection, channel: &[u8], text: &[u8], receivers: usize) {
    let command = request(&[b"PUBLISH", channel, text]);
    exchange(connection, &command, &number(receivers));
}

fn expect_in_any_order(connection: &mut Connection, mut expected: Vec<Vec<u8>>) {
    let received = connection.receive_exactly(expected.iter().map(Vec::len).sum());
    let mut rest = received.as_slice();
    while !expected.is_empty() {
        let found = expected.iter().position(|reply| rest.starts_with(reply));
        let found = found.unwrap_or_else(|| panic!("unexpected \"{}\"", rest.escape_ascii()));
        rest = &rest[expected.remove(found).len()..];
    }
}

fn leave_all(connection: &mut Connection, command: &str, names: &[&str], others: usize) {
    connection.send(&request(&[command.as_bytes()]));
    let kind = command.to_lowercase();
    let mut names = names.to_vec();
    while !names.is_empty() {
        let count = others + names.len() - 1;
        let length = confirmed(&kind, names[0].as_bytes(), count).len();
        let received = connection.receive_exactly(length);
        let found = names
            .iter()
            .position(|name| received == confirmed(&kind, name.as_bytes(), count));
        let found = found.unwrap_or_else(|| panic!("unexpected \"{}\"", received.escape_ascii()));
        names.remove(found);
    }
}

fn next_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

#[test]
fn subscribing_counts_channels_and_patterns_together() {
    on_connection(|connection| {
        change(connection, "SUBSCRIBE count:a", &[1]);
        change(connection, "SUBSCRIBE count:b count:c", &[2, 3]);
        change(connection, "PSUBSCRIBE count:a count:x*", &[4, 5]);
        change(connection, "subscribe count:d", &[6]);
        change(connection, "psubscribe count:y*", &[7]);
    });
}

#[test]
fn subscribing_twice_counts_once() {
    on_connections(2, |connections| {
        let [subscriber, publisher] = connections else {
            unreachable!()
        };
        change(subscriber, "SUBSCRIBE twice twice", &[1, 1]);
        change(subscriber, "SUBSCRIBE other:twice twice", &[2, 2]);
        publish(publisher, b"twice", b"once", 1);
        subscriber.expect_reply(&message(b"twice", b"once"));
        change(subscriber, "PSUBSCRIBE twice:* twice:*", &[3, 3]);
        publish(publisher, b"twice:a", b"once", 1);
        subscriber.expect_reply(&pattern_message("twice:*", "twice:a", "once"));
    });
}

#[test]
fn messages_reach_every_subscriber_of_the_channel() {
    on_connections(4, |connections| {
        let [first, second, third, publisher] = connections else {
            unreachable!()
        };
        publish(publisher, b"every:a", b"early", 0);
        change(first, "SUBSCRIBE every:a", &[1]);
        change(second, "SUBSCRIBE every:b every:a", &[1, 2]);
        change(third, "SUBSCRIBE every:b EVERY:A", &[1, 2]);
        publish(publisher, b"every:a", b"one", 2);
        publish(publisher, b"every:b", b"two", 2);
        publish(publisher, b"every:c", b"three", 0);
        first.expect_reply(&message(b"every:a", b"one"));
        second.expect_reply(&message(b"every:a", b"one"));
        second.expect_reply(&message(b"every:b", b"two"));
        third.expect_reply(&message(b"every:b", b"two"));
    });
}

#[test]
fn patterns_choose_channels() {
    let cases: [(&str, &[&str], &[&str]); 9] = [
        ("shape:*", &["shape:", "shape:a/b\n"], &["shape", "Shape:a"]),
        ("shape:h*o", &["shape:ho", "shape:hello"], &["shape:hell"]),
        ("shape:h?t", &["shape:hat", "shape:h?t"], &["shape:ht"]),
        ("shape:[ab]", &["shape:a", "shape:b"], &["shape:c"]),
        ("shape:[^a]", &["shape:b", "shape:^"], &["shape:a"]),
        ("shape:[a-c]", &["shape:a", "shape:b"], &["shape:d"]),
        ("shape:\\*", &["shape:*"], &["shape:a", "shape:\\*"]),
        ("shape:h\\?t", &["shape:h?t"], &["shape:hat"]),
        ("shape:\\[a]", &["shape:[a]"], &["shape:a"]),
    ];
    on_connections(2, |connections| {
        let [subscriber, publisher] = connections else {
            unreachable!()
        };
        for (pattern, chosen, others) in cases {
            change(subscriber, &format!("PSUBSCRIBE {pattern}"), &[1]);
            for channel in others {
                publish(publisher, channel.as_bytes(), b"no", 0);
            }
            for channel in chosen {
                publish(publisher, channel.as_bytes(), b"yes", 1);
                subscriber.expect_reply(&pattern_message(pattern, channel, "yes"));
            }
            change(subscriber, &format!("PUNSUBSCRIBE {pattern}"), &[0]);
        }
    });
}

#[test]
fn a_message_arrives_through_the_channel_and_each_pattern() {
    on_connections(3, |connections| {
        let [both, one, publisher] = connections else {
            unreachable!()
        };
        change(both, "SUBSCRIBE both:a", &[1]);
        change(both, "PSUBSCRIBE both:* both:?", &[2, 3]);
        change(one, "PSUBSCRIBE both:*", &[1]);
        publish(publisher, b"both:a", b"text", 4);
        let through_all = vec![
            message(b"both:a", b"text"),
            pattern_message("both:*", "both:a", "text"),
            pattern_message("both:?", "both:a", "text"),
        ];
        expect_in_any_order(both, through_all);
        one.expect_reply(&pattern_message("both:*", "both:a", "text"));
    });
}

#[test]
fn unsubscribing_from_some_channels() {
    on_connections(2, |connections| {
        let [subscriber, publisher] = connections else {
            unreachable!()
        };
        change(subscriber, "SUBSCRIBE some:a some:b some:c", &[1, 2, 3]);
        change(subscriber, "PSUBSCRIBE some:a some:x*", &[4, 5]);
        change(subscriber, "UNSUBSCRIBE some:a", &[4]);
        publish(publisher, b"some:a", b"text", 1);
        subscriber.expect_reply(&pattern_message("some:a", "some:a", "text"));
        change(subscriber, "UNSUBSCRIBE some:b some:b none", &[3, 3, 3]);
        publish(publisher, b"some:b", b"text", 0);
        change(subscriber, "PUNSUBSCRIBE some:c some:a", &[3, 2]);
        publish(publisher, b"some:a", b"text", 0);
        publish(publisher, b"some:c", b"text", 1);
        subscriber.expect_reply(&message(b"some:c", b"text"));
        change(subscriber, "PUNSUBSCRIBE some:x*", &[1]);
        change(subscriber, "unsubscribe some:c", &[0]);
        run(subscriber, "GET never-set", b"$-1\r\n");
    });
}

#[test]
fn unsubscribing_from_all() {
    on_connections(2, |connections| {
        let [subscriber, publisher] = connections else {
            unreachable!()
        };
        change(subscriber, "SUBSCRIBE all:a all:b all:c", &[1, 2, 3]);
        change(subscriber, "PSUBSCRIBE all:?* all:a*", &[4, 5]);
        leave_all(subscriber, "UNSUBSCRIBE", &["all:a", "all:b", "all:c"], 2);
        run(subscriber, "UNSUBSCRIBE", &nothing_left("unsubscribe", 2));
        publish(publisher, b"all:b", b"text", 1);
        subscriber.expect_reply(&pattern_message("all:?*", "all:b", "text"));
        leave_all(subscriber, "PUNSUBSCRIBE", &["all:?*", "all:a*"], 0);
        publish(publisher, b"all:a", b"text", 0);
        run(subscriber, "GET never-set", b"$-1\r\n");
    });
}

#[test]
fn unsubscribing_with_nothing_subscribed() {
    on_connection(|connection| {
        run(connection, "UNSUBSCRIBE", &nothing_left("unsubscribe", 0));
        run(connection, "PUNSUBSCRIBE", &nothing_left("punsubscribe", 0));
        change(connection, "UNSUBSCRIBE none:a none:b", &[0, 0]);
        change(connection, "PUNSUBSCRIBE none:* none:?", &[0, 0]);
    });
}

#[test]
fn messages_of_one_publisher_stay_in_order() {
    on_connections(3, |connections| {
        let [first, second, publisher] = connections else {
            unreachable!()
        };
        change(first, "SUBSCRIBE order:0 order:1", &[1, 2]);
        change(second, "SUBSCRIBE order:1 order:0", &[1, 2]);
        let mut commands = Vec::new();
        let mut messages = Vec::new();
        for position in 0..500 {
            let channel = format!("order:{}", position % 2);
            let text = position.to_string();
            commands.extend(request(&[b"PUBLISH", channel.as_bytes(), text.as_bytes()]));
            messages.extend(message(channel.as_bytes(), text.as_bytes()));
        }
        exchange(publisher, &commands, &number(2).repeat(500));
        first.expect_reply(&messages);
        second.expect_reply(&messages);
    });
}

#[test]
fn empty_and_binary_channels_and_messages() {
    let binary: &[u8] = b"\0\r\n\xff channel";
    on_connections(2, |connections| {
        let [subscriber, publisher] = connections else {
            unreachable!()
        };
        let replies = [
            confirmed("subscribe", b"", 1),
            confirmed("subscribe", binary, 2),
        ];
        let command = request(&[b"SUBSCRIBE", b"", binary]);
        exchange(subscriber, &command, &replies.concat());
        for channel in [b"", binary] {
            for text in [&b""[..], b"\r\n\0\xfe$5\r\n"] {
                publish(publisher, channel, text, 1);
                subscriber.expect_reply(&message(channel, text));
            }
        }
        publish(publisher, b"\0\r\n\xff", b"text", 0);
    });
}

#[test]
fn a_message_of_one_megabyte() {
    let text: Vec<u8> = (0..MB).map(|position| (position % 251) as u8).collect();
    on_connections(3, |connections| {
        let [first, second, publisher] = connections else {
            unreachable!()
        };
        change(first, "SUBSCRIBE large", &[1]);
        change(second, "SUBSCRIBE large", &[1]);
        publish(publisher, b"large", &text, 2);
        publish(publisher, b"large", b"after", 2);
        let messages = [message(b"large", &text), message(b"large", b"after")].concat();
        first.expect_reply(&messages);
        second.expect_reply(&messages);
    });
}

#[test]
fn a_closed_subscriber_is_no_longer_counted() {
    on_connections(2, |connections| {
        let [subscriber, publisher] = connections else {
            unreachable!()
        };
        change(subscriber, "SUBSCRIBE closed:a", &[1]);
        then_disconnect(|leaving| {
            change(leaving, "SUBSCRIBE closed:a", &[1]);
            change(leaving, "PSUBSCRIBE closed:*", &[2]);
            publish(publisher, b"closed:a", b"text", 3);
        });
        subscriber.expect_reply(&message(b"closed:a", b"text"));
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            publisher.send(&request(&[b"PUBLISH", b"closed:a", b"again"]));
            let receivers = publisher.receive_exactly(number(1).len());
            subscriber.expect_reply(&message(b"closed:a", b"again"));
            if receivers == number(1) {
                break;
            }
            assert!(Instant::now() < deadline, "still counted after closing");
            sleep(Duration::from_millis(5));
        }
        publish(publisher, b"closed:b", b"text", 0);
    });
}

#[test]
fn channels_are_the_same_in_all_databases() {
    on_connections(2, |connections| {
        let [subscriber, publisher] = connections else {
            unreachable!()
        };
        run(subscriber, "SELECT 3", OK);
        change(subscriber, "SUBSCRIBE database", &[1]);
        for database in ["0", "3", "5"] {
            run(publisher, &format!("SELECT {database}"), OK);
            publish(publisher, b"database", database.as_bytes(), 1);
            subscriber.expect_reply(&message(b"database", database.as_bytes()));
        }
    });
}

#[test]
fn wrong_number_of_words() {
    on_connection(|connection| {
        for (line, name) in [
            ("SUBSCRIBE", "subscribe"),
            ("PSUBSCRIBE", "psubscribe"),
            ("PUBLISH", "publish"),
            ("PUBLISH wrong", "publish"),
            ("publish wrong text more", "publish"),
        ] {
            let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
            run(connection, line, error.as_bytes());
            run(connection, "MULTI", OK);
            run(connection, line, error.as_bytes());
            run(connection, "EXEC", ABORTED);
        }
    });
}

#[test]
fn one_hundred_subscribers() {
    on_connections(101, |connections| {
        let (publisher, subscribers) = connections.split_first_mut().unwrap();
        for subscriber in subscribers.iter_mut() {
            change(subscriber, "SUBSCRIBE hundred", &[1]);
        }
        publish(publisher, b"hundred", b"one", 100);
        publish(publisher, b"hundred", b"two", 100);
        let messages = [message(b"hundred", b"one"), message(b"hundred", b"two")].concat();
        for subscriber in subscribers {
            subscriber.expect_reply(&messages);
        }
    });
}

#[test]
fn publish_in_a_transaction_waits_for_exec() {
    on_connections(3, |connections| {
        let [subscriber, publisher, other] = connections else {
            unreachable!()
        };
        change(subscriber, "SUBSCRIBE exec", &[1]);
        run(publisher, "MULTI", OK);
        run(publisher, "PUBLISH exec dropped", QUEUED);
        run(publisher, "DISCARD", OK);
        run(publisher, "MULTI", OK);
        run(publisher, "PUBLISH exec one", QUEUED);
        run(publisher, "ECHO between", QUEUED);
        run(publisher, "PUBLISH exec two", QUEUED);
        publish(other, b"exec", b"before", 1);
        subscriber.expect_reply(&message(b"exec", b"before"));
        run(publisher, "EXEC", b"*3\r\n:1\r\n$7\r\nbetween\r\n:1\r\n");
        subscriber.expect_reply(&message(b"exec", b"one"));
        subscriber.expect_reply(&message(b"exec", b"two"));
    });
}

#[test]
fn command_info_of_the_channel_commands() {
    for (name, words) in [
        ("subscribe", ":-2"),
        ("psubscribe", ":-2"),
        ("unsubscribe", ":-1"),
        ("punsubscribe", ":-1"),
        ("publish", ":3"),
    ] {
        then_disconnect(|connection| {
            connection.send(&request(&[b"COMMAND", b"INFO", name.as_bytes()]));
            assert_eq!(next_line(connection), "*1");
            let parts = next_line(connection);
            assert!(parts.starts_with('*'), "{name} is described by {parts}");
            connection.expect_reply(&bulk(name.as_bytes()));
            assert_eq!(next_line(connection), words, "words of {name}");
            let flags = next_line(connection);
            for _ in 0..flags[1..].parse().unwrap() {
                next_line(connection);
            }
            connection.expect_reply(b":0\r\n:0\r\n:0\r\n");
        });
    }
}
