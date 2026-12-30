use support::{Connection, array, connect, on_connection, request, run};

const SYNTAX: &str = "-ERR syntax error";
const WRONG_TYPE: &str = "-WRONGTYPE Operation against a key holding the wrong kind of value";
const NO_FREQUENCY: &str = "-ERR An LFU maxmemory policy is not selected, access frequency not \
    tracked. Please note that when switching between policies at runtime LRU and LFU data will \
    take some time to adjust.";

fn send(connection: &mut Connection, line: &str) {
    println!("{line}");
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    line.truncate(line.len() - 2);
    String::from_utf8(line).unwrap()
}

fn read_error(connection: &mut Connection) -> String {
    let line = read_line(connection);
    if let Some(count) = line.strip_prefix('*') {
        for _ in 0..count.parse().unwrap_or(0) {
            read_error(connection);
        }
    }
    line
}

fn check_errors(prepared: &[&str], errors: &[(&str, &str)]) {
    on_connection(|connection| {
        for line in prepared {
            run(connection, line, b"+OK\r\n");
        }
        let mut wrong = Vec::new();
        for (line, error) in errors {
            send(connection, line);
            let reply = read_error(connection);
            if reply != *error {
                wrong.push(format!("{line}\n  expected {error}\n  received {reply}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    });
}

#[test]
fn xpending_with_too_many_words() {
    check_errors(
        &["XGROUP CREATE many g 0 MKSTREAM", "SET many-text x"],
        &[
            ("XPENDING many g IDLE 0 - + 10 one more", SYNTAX),
            ("XPENDING many g IDLE text - + 10 one more", SYNTAX),
            ("XPENDING many other IDLE 0 - + 10 one more", SYNTAX),
            ("XPENDING many-missing g IDLE 0 - + 10 one more", SYNTAX),
            ("XPENDING many-text g IDLE 0 - + 10 one more", SYNTAX),
        ],
    );
}

#[test]
fn xpending_with_too_few_words() {
    check_errors(
        &["XGROUP CREATE few g 0 MKSTREAM", "SET few-text x"],
        &[
            ("XPENDING few g IDLE text", SYNTAX),
            ("XPENDING few other IDLE text", SYNTAX),
            ("XPENDING few-missing g IDLE text", SYNTAX),
            ("XPENDING few-text g IDLE text", SYNTAX),
        ],
    );
}

#[test]
fn xackdel_on_a_key_of_another_kind() {
    check_errors(
        &["SET ackdel x"],
        &[
            ("XACKDEL ackdel g IDS x 1-1", WRONG_TYPE),
            ("XACKDEL ackdel g IDS 0 1-1", WRONG_TYPE),
            ("XACKDEL ackdel g IDS 2 1-1", WRONG_TYPE),
            ("XACKDEL ackdel g WRONG IDS 1 1-1", WRONG_TYPE),
        ],
    );
}

#[test]
fn xdelex_on_a_key_of_another_kind() {
    check_errors(
        &["SET delex x"],
        &[
            ("XDELEX delex IDS x 1-1", WRONG_TYPE),
            ("XDELEX delex IDS 0 1-1", WRONG_TYPE),
            ("XDELEX delex IDS 2 1-1", WRONG_TYPE),
            ("XDELEX delex WRONG IDS 1 1-1", WRONG_TYPE),
        ],
    );
}

#[test]
fn xinfo_errors_show_the_subcommand_as_it_was_sent() {
    let error = |name: &str| {
        format!(
            "-ERR unknown subcommand or wrong number of arguments for '{name}'. Try XINFO HELP."
        )
    };
    check_errors(
        &["XGROUP CREATE info g 0 MKSTREAM"],
        &[
            ("XINFO stReam info more", &error("stReam")),
            ("XINFO stream info more", &error("stream")),
            ("XINFO StreaM info FULL COUNT", &error("StreaM")),
            ("XINFO sTREAM info one more word", &error("sTREAM")),
        ],
    );
}

#[test]
fn object_freq_without_an_lfu_policy() {
    check_errors(
        &["SET freq x", "XGROUP CREATE freq-stream g 0 MKSTREAM"],
        &[
            ("OBJECT FREQ freq", NO_FREQUENCY),
            ("object freq freq-stream", NO_FREQUENCY),
        ],
    );
}

fn check_empty_name(subscribe: &str, list: &str, name: &str) {
    let mut subscriber = connect("subscriber: ");
    send(&mut subscriber, &format!("{subscribe}  {name}"));
    for (number, channel) in ["", name].iter().enumerate() {
        let kind = subscribe.to_lowercase();
        let start = array(&[kind.as_str(), channel]);
        let mut confirmed = start.strip_prefix(b"*2").unwrap().to_vec();
        confirmed.splice(0..0, *b"*3");
        confirmed.extend(format!(":{}\r\n", number + 1).into_bytes());
        subscriber.expect_reply(&confirmed);
    }
    on_connection(|connection| {
        run(connection, &format!("PUBSUB {list} "), &array(&[""]));
        run(
            connection,
            &format!("PUBSUB {list} {name}"),
            &array(&[name]),
        );
        run(connection, &format!("PUBSUB {list} *"), &array(&[name]));
    });
}

#[test]
fn a_star_leaves_out_the_channel_with_an_empty_name() {
    check_empty_name("SUBSCRIBE", "CHANNELS", "news");
}

#[test]
fn a_star_leaves_out_the_shard_channel_with_an_empty_name() {
    check_empty_name("SSUBSCRIBE", "SHARDCHANNELS", "shard-news");
}
