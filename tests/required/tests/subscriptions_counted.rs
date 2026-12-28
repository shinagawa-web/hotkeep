use support::{Connection, array, expect_members, on_connections, run};

fn change(connection: &mut Connection, command: &str, name: &str, count: usize) {
    let mut reply = array(&[command.to_lowercase().as_str(), name]);
    reply[1] = b'3';
    reply.extend(format!(":{count}\r\n").bytes());
    run(connection, &format!("{command} {name}"), &reply);
}

fn expect_counts(connection: &mut Connection, channels: &[&str], patterns: usize) {
    run(connection, "PUBSUB CHANNELS", b"");
    let start = format!("*{}\r\n", channels.len());
    expect_members(connection, start.as_bytes(), channels);
    let reply = format!(":{patterns}\r\n");
    run(connection, "PUBSUB NUMPAT", reply.as_bytes());
}

#[test]
fn counts_channels_and_patterns() {
    on_connections(3, |connections| {
        let [first, second, third] = connections else {
            unreachable!()
        };
        expect_counts(third, &[], 0);
        change(first, "SUBSCRIBE", "a", 1);
        change(first, "SUBSCRIBE", "b", 2);
        change(second, "SUBSCRIBE", "a", 1);
        expect_counts(third, &["a", "b"], 0);
        change(first, "PSUBSCRIBE", "a*", 3);
        change(first, "PSUBSCRIBE", "b*", 4);
        change(second, "PSUBSCRIBE", "a*", 2);
        expect_counts(third, &["a", "b"], 2);
        change(second, "PUNSUBSCRIBE", "a*", 1);
        expect_counts(third, &["a", "b"], 2);
        change(first, "PUNSUBSCRIBE", "a*", 3);
        expect_counts(third, &["a", "b"], 1);
        change(first, "UNSUBSCRIBE", "a", 2);
        expect_counts(third, &["a", "b"], 1);
        change(second, "UNSUBSCRIBE", "a", 0);
        expect_counts(third, &["b"], 1);
        run(first, "RESET", b"+RESET\r\n");
        expect_counts(third, &[], 0);
    });
}
