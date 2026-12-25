use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{Builder, Scope, scope, sleep};
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, bulk, exchange, get, on_connection, on_connections, request, set,
    then_disconnect, then_reset, until_closed,
};

const LARGE: usize = 5 * 1024 * 1024;
const LIMIT: Duration = Duration::from_secs(5);
const PING: &[u8] = b"*1\r\n$4\r\nPING\r\n";

fn start<'scope>(
    scope: &'scope Scope<'scope, '_>,
    name: String,
    run: impl FnOnce() + Send + 'scope,
) {
    Builder::new().name(name).spawn_scoped(scope, run).unwrap();
}

fn check_others_are_served(key: &str) {
    on_connection(|other| {
        set(other, key.as_bytes(), b"served");
        get(other, key.as_bytes(), b"$6\r\nserved\r\n");
    });
}

fn wait_until_stored(connection: &mut Connection, key: &[u8], value: &[u8]) {
    let deadline = Instant::now() + LIMIT;
    let expected = bulk(value);
    loop {
        connection.send(&request(&[b"GET", key]));
        let reply = connection.receive_exactly(expected.len());
        if reply == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{} is still \"{}\", not \"{}\"",
            key.escape_ascii(),
            reply.escape_ascii(),
            expected.escape_ascii()
        );
    }
}

fn leave_in_every_way(bytes: &[u8]) {
    until_closed(|connection| {
        connection.send(bytes);
        connection.finish_sending();
    });
    then_disconnect(|connection| connection.send(bytes));
    then_reset(|connection| connection.send(bytes));
}

fn check_cut(other: &mut Connection, name: &str, value: &[u8], position: usize) {
    let old = format!("old value, cut at {position}");
    let kept = format!("{name}-kept");
    let missing = format!("{name}-none");
    set(other, kept.as_bytes(), old.as_bytes());
    for key in [&kept, &missing] {
        leave_in_every_way(&request(&[b"SET", key.as_bytes(), value])[..position]);
    }
    get(other, kept.as_bytes(), &bulk(old.as_bytes()));
    get(other, missing.as_bytes(), MISSING);
}

fn check_same_key(key: &'static str, length: usize, rounds: usize) {
    const WRITERS: usize = 4;
    on_connection(|connection| set(connection, key.as_bytes(), &vec![0; length]));
    scope(|scope| {
        for writer in 0..WRITERS {
            start(scope, format!("writer {writer}"), move || {
                on_connection(|connection| {
                    for round in 0..rounds {
                        let letter = (round * WRITERS + writer) as u8;
                        set(connection, key.as_bytes(), &vec![letter; length]);
                    }
                });
            });
        }
        for reader in 0..2 {
            start(scope, format!("reader {reader}"), move || {
                on_connection(|connection| {
                    let request = request(&[b"GET", key.as_bytes()]);
                    let reply_length = bulk(&vec![0; length]).len();
                    for round in 0..rounds * 2 {
                        connection.send(&request);
                        let reply = connection.receive_exactly(reply_length);
                        let letter = reply[reply_length - 3];
                        assert!(
                            usize::from(letter) < rounds * WRITERS
                                && reply == bulk(&vec![letter; length]),
                            "GET {round} gave a value that no connection wrote"
                        );
                    }
                });
            });
        }
    });
}

#[test]
fn five_hundred_at_once() {
    on_connections(500, |connections| {
        for (number, connection) in connections.iter_mut().enumerate() {
            let key = format!("at-once-{number}");
            set(connection, key.as_bytes(), number.to_string().as_bytes());
        }
        for (number, connection) in connections.iter_mut().enumerate() {
            let key = format!("at-once-{number}");
            connection.send(&request(&[b"GET", key.as_bytes()]));
        }
        for (number, connection) in connections.iter_mut().enumerate() {
            connection.expect_reply(&bulk(number.to_string().as_bytes()));
        }
    });
}

#[test]
fn three_thousand_one_after_another() {
    for number in 0..3000 {
        let number = format!("connection {number}");
        then_disconnect(|connection| {
            exchange(
                connection,
                &request(&[b"PING", number.as_bytes()]),
                &bulk(number.as_bytes()),
            );
        });
    }
    check_others_are_served("one-after-another");
}

#[test]
fn half_close_after_complete_requests() {
    until_closed(|connection| {
        connection.send(PING);
        connection.finish_sending();
        connection.expect_reply(b"+PONG\r\n");
    });
    until_closed(|connection| {
        connection.send(
            b"*3\r\n$3\r\nSET\r\n$4\r\nhalf\r\n$5\r\nvalue\r\n\
              *2\r\n$3\r\nGET\r\n$4\r\nhalf\r\n",
        );
        connection.finish_sending();
        connection.expect_reply(b"+OK\r\n$5\r\nvalue\r\n");
    });
}

#[test]
fn request_cut_at_every_position() {
    let length = request(&[b"SET", b"cut-kept", b"new value"]).len();
    on_connection(|other| {
        for position in 1..length {
            check_cut(other, "cut", b"new value", position);
        }
    });
}

#[test]
fn large_value_cut() {
    on_connection(|other| check_cut(other, "large-cut", &vec![b'x'; LARGE], LARGE / 2));
}

#[test]
fn pipeline_cut_in_the_last_command() {
    let requests = [
        request(&[b"SET", b"pipeline-first", b"new"]),
        request(&[b"SET", b"pipeline-second", b"new"]),
        request(&[b"SET", b"pipeline-last", b"new"]),
    ]
    .concat();
    let cut = &requests[..requests.len() - 2];
    on_connection(|other| {
        let set_old = |other: &mut Connection| {
            for key in ["pipeline-first", "pipeline-second", "pipeline-last"] {
                set(other, key.as_bytes(), b"old");
            }
        };
        set_old(other);
        until_closed(|connection| {
            connection.send(cut);
            connection.finish_sending();
            connection.expect_reply(b"+OK\r\n+OK\r\n");
        });
        get(other, b"pipeline-first", b"$3\r\nnew\r\n");
        get(other, b"pipeline-second", b"$3\r\nnew\r\n");
        get(other, b"pipeline-last", b"$3\r\nold\r\n");
        set_old(other);
        then_disconnect(|connection| connection.send(cut));
        wait_until_stored(other, b"pipeline-first", b"new");
        wait_until_stored(other, b"pipeline-second", b"new");
        get(other, b"pipeline-last", b"$3\r\nold\r\n");
    });
}

#[test]
fn small_reply_not_read() {
    for _ in 0..100 {
        then_disconnect(|connection| connection.send(PING));
        then_disconnect(|connection| connection.send(&PING.repeat(20)));
        then_reset(|connection| connection.send(PING));
    }
    check_others_are_served("small-not-read");
}

#[test]
fn large_reply_not_read() {
    on_connection(|connection| set(connection, b"not-read", &vec![b'x'; LARGE]));
    let get_large = request(&[b"GET", b"not-read"]);
    for _ in 0..10 {
        then_disconnect(|connection| connection.send(&get_large));
        then_reset(|connection| connection.send(&get_large));
    }
    check_others_are_served("large-not-read");
}

#[test]
fn disconnect_during_a_large_reply() {
    let value = vec![b'x'; LARGE];
    let reply = bulk(&value);
    on_connection(|connection| set(connection, b"during-reply", &value));
    for _ in 0..10 {
        then_disconnect(|connection| {
            connection.send(&request(&[b"GET", b"during-reply"]));
            connection.expect_reply(&reply[..64 * 1024]);
        });
    }
    on_connection(|connection| get(connection, b"during-reply", &reply));
}

#[test]
fn connections_that_send_nothing() {
    on_connection(|silent| {
        leave_in_every_way(b"");
        check_others_are_served("nothing-sent");
        exchange(silent, PING, b"+PONG\r\n");
    });
}

#[test]
fn disconnects_while_others_work() {
    on_connection(|connection| set(connection, b"leaving", &vec![b'x'; LARGE]));
    scope(|scope| {
        for number in 0..4 {
            start(scope, format!("leaving {number}"), move || {
                for _ in 0..50 {
                    leave_in_every_way(b"");
                    leave_in_every_way(b"*3\r\n$3\r\nSET\r\n$7\r\nleaving\r\n$9\r\nabc");
                    then_disconnect(|connection| connection.send(&PING.repeat(20)));
                    then_disconnect(|connection| {
                        connection.send(&request(&[b"GET", b"leaving"]));
                    });
                }
            });
            start(scope, format!("working {number}"), move || {
                on_connection(|connection| {
                    let key = format!("working-{number}");
                    for round in 0..500 {
                        let value = format!("{number}-{round} ").repeat(round + 1);
                        set(connection, key.as_bytes(), value.as_bytes());
                        get(connection, key.as_bytes(), &bulk(value.as_bytes()));
                    }
                });
            });
        }
    });
}

#[test]
fn small_values_for_the_same_key() {
    check_same_key("same-small", 100, 60);
}

#[test]
fn large_values_for_the_same_key() {
    check_same_key("same-large", 300_000, 25);
}

#[test]
fn answered_set_is_seen_by_another_connection() {
    on_connection(|writer| {
        on_connection(|reader| {
            for number in 0..500 {
                let value = number.to_string();
                set(writer, b"seen", value.as_bytes());
                get(reader, b"seen", &bulk(value.as_bytes()));
            }
        });
    });
}

#[test]
fn reader_never_sees_an_older_value() {
    const LAST: usize = 2000;
    let answered = AtomicUsize::new(0);
    on_connection(|connection| set(connection, b"newer", b"0000"));
    scope(|scope| {
        start(scope, "writer".into(), || {
            on_connection(|connection| {
                for number in 1..=LAST {
                    set(connection, b"newer", format!("{number:04}").as_bytes());
                    answered.store(number, Ordering::SeqCst);
                }
            });
        });
        start(scope, "reader".into(), || {
            on_connection(|connection| {
                let mut oldest = 0;
                for _ in 0..LAST {
                    oldest = oldest.max(answered.load(Ordering::SeqCst));
                    connection.send(&request(&[b"GET", b"newer"]));
                    let reply = connection.receive_exactly(10);
                    let text = String::from_utf8_lossy(&reply);
                    let number = text[4..8].parse().unwrap();
                    assert!(number >= oldest, "{number} came after {oldest}");
                    oldest = number;
                }
            });
        });
    });
}

#[test]
fn client_that_never_reads() {
    on_connection(|connection| set(connection, b"never-read", &[b'x'; 10_000]));
    let requests = request(&[b"GET", b"never-read"]).repeat(1000);
    then_disconnect(|connection| {
        for _ in 0..500 {
            if !connection.send_if_taken(&requests) {
                break;
            }
        }
        check_others_are_served("during-never-read");
    });
    check_others_are_served("after-never-read");
}

#[test]
fn long_pipeline_read_late() {
    let key = [b'k'; 200];
    let reply = bulk(&[b'x'; 10_000]);
    let numbers = || (0..3000).map(|number| number.to_string());
    let requests: Vec<u8> = numbers()
        .flat_map(|number| {
            [
                request(&[b"GET", &key]),
                request(&[b"PING", number.as_bytes()]),
            ]
        })
        .flatten()
        .collect();
    on_connection(|connection| {
        set(connection, &key, &[b'x'; 10_000]);
        connection.while_sending(&requests, |connection| {
            sleep(Duration::from_millis(200));
            for number in numbers() {
                connection.expect_reply(&reply);
                connection.expect_reply(&bulk(number.as_bytes()));
            }
        });
    });
}
