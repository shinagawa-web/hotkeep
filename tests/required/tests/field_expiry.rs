use std::time::{SystemTime, UNIX_EPOCH};
use support::{Connection, bulk, exchange, hgetall, on_connection, request};

const COMMANDS: [Command; 4] = [
    Command {
        name: "HEXPIRE",
        near: 5000,
        far: 9000,
        past: 0,
        read: "HTTL",
        exact: false,
    },
    Command {
        name: "HPEXPIRE",
        near: 5000000,
        far: 9000000,
        past: 0,
        read: "HPTTL",
        exact: false,
    },
    Command {
        name: "HEXPIREAT",
        near: 5000000000,
        far: 9000000000,
        past: 1,
        read: "HEXPIRETIME",
        exact: true,
    },
    Command {
        name: "HPEXPIREAT",
        near: 5000000000001,
        far: 9000000000001,
        past: 1,
        read: "HPEXPIRETIME",
        exact: true,
    },
];

struct Command {
    name: &'static str,
    near: i64,
    far: i64,
    past: i64,
    read: &'static str,
    exact: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Missing,
    Forever,
    Near,
    Far,
}
use State::{Far, Forever, Missing, Near};

impl Command {
    fn start(&self, connection: &mut Connection, key: &str, state: State) {
        send(connection, &format!("DEL {key}"));
        line(connection);
        run(connection, &format!("HSET {key} other 1"), ":1");
        if state != Missing {
            run(connection, &format!("HSET {key} field 2"), ":1");
        }
        let time = match state {
            Missing | Forever => return,
            Near => self.near,
            Far => self.far,
        };
        let set = format!("{} {key} {time} FIELDS 1 field", self.name);
        run(connection, &set, "*1 :1");
    }

    fn expect(&self, connection: &mut Connection, key: &str, state: State) {
        let read = format!("{} {key} FIELDS 2 field other", self.read);
        let received = numbers(connection, &read);
        assert_eq!(received.len(), 2);
        assert_eq!(received[1], -1);
        let time = match state {
            Missing => return assert_eq!(received[0], -2),
            Forever => return assert_eq!(received[0], -1),
            Near => self.near,
            Far => self.far,
        };
        let least = if self.exact { time } else { time - time / 5 };
        assert!((least..=time).contains(&received[0]), "{received:?}");
    }
}

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn run(connection: &mut Connection, line: &str, reply: &str) {
    println!("{line}");
    send(connection, line);
    connection.expect_reply(format!("{}\r\n", reply.replace(' ', "\r\n")).as_bytes());
}

fn check(steps: &[(&str, &str)]) {
    on_connection(|connection| {
        for (line, reply) in steps {
            run(connection, line, reply);
        }
    });
}

fn line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn number(connection: &mut Connection, start: char) -> i64 {
    let line = line(connection);
    let number = line.strip_prefix(start).map(str::parse);
    match number {
        Some(Ok(number)) => number,
        _ => panic!("received {line:?}"),
    }
}

fn numbers(connection: &mut Connection, line: &str) -> Vec<i64> {
    send(connection, line);
    let count = number(connection, '*');
    (0..count).map(|_| number(connection, ':')).collect()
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

fn check_options(key: &str, options: &[&str], cases: &[(State, &str, i64, State)]) {
    on_connection(|connection| {
        for command in &COMMANDS {
            for option in options {
                for (start, time, reply, end) in cases {
                    let time = match *time {
                        "near" => command.near,
                        "far" => command.far,
                        _ => command.past,
                    };
                    println!("{start:?}");
                    command.start(connection, key, *start);
                    let line = format!("{} {key} {time} {option}FIELDS 1 field", command.name);
                    run(connection, &line, &format!("*1 :{reply}"));
                    command.expect(connection, key, *end);
                }
            }
        }
    });
}

#[test]
fn without_an_option() {
    check_options(
        "plain",
        &[""],
        &[
            (Forever, "near", 1, Near),
            (Near, "far", 1, Far),
            (Far, "near", 1, Near),
            (Far, "far", 1, Far),
            (Forever, "past", 2, Missing),
            (Near, "past", 2, Missing),
            (Missing, "near", -2, Missing),
            (Missing, "past", -2, Missing),
        ],
    );
}

#[test]
fn nx_sets_only_the_first_expiry() {
    check_options(
        "nx",
        &["NX ", "nx ", "NX NX "],
        &[
            (Forever, "near", 1, Near),
            (Near, "far", 0, Near),
            (Far, "near", 0, Far),
            (Forever, "past", 2, Missing),
            (Near, "past", 0, Near),
            (Missing, "near", -2, Missing),
        ],
    );
}

#[test]
fn xx_changes_only_an_expiry() {
    check_options(
        "xx",
        &["XX ", "xx "],
        &[
            (Forever, "near", 0, Forever),
            (Near, "far", 1, Far),
            (Far, "near", 1, Near),
            (Forever, "past", 0, Forever),
            (Near, "past", 2, Missing),
            (Missing, "near", -2, Missing),
        ],
    );
}

#[test]
fn gt_takes_no_expiry_for_the_latest() {
    check_options(
        "gt",
        &["GT ", "gt ", "XX GT ", "GT XX "],
        &[
            (Forever, "far", 0, Forever),
            (Near, "far", 1, Far),
            (Far, "near", 0, Far),
            (Forever, "past", 0, Forever),
            (Near, "past", 0, Near),
            (Missing, "far", -2, Missing),
        ],
    );
}

#[test]
fn lt_takes_no_expiry_for_the_latest() {
    check_options(
        "lt",
        &["LT ", "lt "],
        &[
            (Forever, "far", 1, Far),
            (Near, "far", 0, Near),
            (Far, "near", 1, Near),
            (Forever, "past", 2, Missing),
            (Near, "past", 2, Missing),
            (Missing, "near", -2, Missing),
        ],
    );
}

#[test]
fn xx_and_lt_together() {
    check_options(
        "xx-lt",
        &["XX LT ", "LT XX "],
        &[
            (Forever, "near", 0, Forever),
            (Near, "far", 0, Near),
            (Far, "near", 1, Near),
            (Forever, "past", 0, Forever),
            (Near, "past", 2, Missing),
        ],
    );
}

#[test]
fn gt_and_lt_refuse_the_same_time() {
    check(&[
        ("HSET same a 1", ":1"),
        ("HEXPIREAT same 5000000000 FIELDS 1 a", "*1 :1"),
        ("HEXPIREAT same 5000000000 GT FIELDS 1 a", "*1 :0"),
        ("HEXPIREAT same 5000000000 LT FIELDS 1 a", "*1 :0"),
        ("HPEXPIREAT same 5000000000001 LT FIELDS 1 a", "*1 :0"),
        ("HPEXPIREAT same 5000000000001 GT FIELDS 1 a", "*1 :1"),
        ("HPEXPIRETIME same FIELDS 1 a", "*1 :5000000000001"),
    ]);
}

#[test]
fn many_fields_are_answered_in_order() {
    check(&[
        ("HSET many a 1 b 2 c 3", ":3"),
        ("HEXPIREAT many 5000000000 FIELDS 3 c x a", "*3 :1 :-2 :1"),
        (
            "HEXPIRETIME many FIELDS 4 a b c x",
            "*4 :5000000000 :-1 :5000000000 :-2",
        ),
        (
            "HEXPIREAT many 6000000000 NX FIELDS 3 a b x",
            "*3 :0 :1 :-2",
        ),
        ("HEXPIREAT many 5500000000 GT FIELDS 3 a b c", "*3 :1 :0 :1"),
        (
            "HEXPIRETIME many FIELDS 3 a b c",
            "*3 :5500000000 :6000000000 :5500000000",
        ),
        ("HPERSIST many FIELDS 3 x b a", "*3 :-2 :1 :1"),
        ("HEXPIRETIME many FIELDS 3 a b c", "*3 :-1 :-1 :5500000000"),
    ]);
}

#[test]
fn fields_given_twice() {
    check(&[
        ("HSET twice a 1 b 2", ":2"),
        ("HEXPIREAT twice 5000000000 FIELDS 2 a a", "*2 :1 :1"),
        ("HEXPIREAT twice 6000000000 GT FIELDS 2 a a", "*2 :1 :0"),
        ("HEXPIREAT twice 6000000000 NX FIELDS 2 b b", "*2 :1 :0"),
        (
            "HEXPIRETIME twice FIELDS 2 a a",
            "*2 :6000000000 :6000000000",
        ),
        ("HPERSIST twice FIELDS 2 a a", "*2 :1 :-1"),
        ("HEXPIRE twice 0 FIELDS 2 a a", "*2 :2 :-2"),
        ("HLEN twice", ":1"),
    ]);
}

#[test]
fn hpersist() {
    check(&[
        ("HSET persist a 1 b 2", ":2"),
        ("HPERSIST persist FIELDS 1 a", "*1 :-1"),
        ("HEXPIRE persist 1000 FIELDS 1 a", "*1 :1"),
        ("HPERSIST persist FIELDS 3 a b x", "*3 :1 :-1 :-2"),
        ("HTTL persist FIELDS 2 a b", "*2 :-1 :-1"),
        ("HGET persist a", "$1 1"),
    ]);
}

#[test]
fn missing_keys() {
    on_connection(|connection| {
        for line in [
            "HEXPIRE missing 1000",
            "HEXPIRE missing 0",
            "HPEXPIRE missing 1000 NX",
            "HEXPIREAT missing 5000000000 XX",
            "HPEXPIREAT missing 1 LT",
            "HTTL missing",
            "HPTTL missing",
            "HEXPIRETIME missing",
            "HPEXPIRETIME missing",
            "HPERSIST missing",
        ] {
            run(connection, &format!("{line} FIELDS 2 a b"), "*2 :-2 :-2");
        }
        run(connection, "EXISTS missing", ":0");
    });
}

#[test]
fn times_in_the_past_delete_fields() {
    on_connection(|connection| {
        run(connection, "HSET past a 1 b 2 c 3 d 4 e 5", ":5");
        run(connection, "HEXPIRE past 0 FIELDS 2 a x", "*2 :2 :-2");
        run(connection, "HPEXPIRE past 0 FIELDS 1 b", "*1 :2");
        run(connection, "HEXPIREAT past 0 FIELDS 1 c", "*1 :2");
        run(connection, "HLEN past", ":2");
        hgetall(connection, b"past", &[("d", "4"), ("e", "5")]);
        run(connection, "HPEXPIREAT past 1 FIELDS 2 e d", "*2 :2 :2");
        run(connection, "EXISTS past", ":0");
        run(connection, "TYPE past", "+none");
    });
}

#[test]
fn seconds_are_rounded_to_the_nearest() {
    check(&[
        ("HSET rounded a 1", ":1"),
        ("HPEXPIREAT rounded 5000000000499 FIELDS 1 a", "*1 :1"),
        ("HEXPIRETIME rounded FIELDS 1 a", "*1 :5000000000"),
        ("HPEXPIREAT rounded 5000000000500 FIELDS 1 a", "*1 :1"),
        ("HEXPIRETIME rounded FIELDS 1 a", "*1 :5000000001"),
        ("HPEXPIRETIME rounded FIELDS 1 a", "*1 :5000000000500"),
        ("HEXPIREAT rounded 5000000002 FIELDS 1 a", "*1 :1"),
        ("HPEXPIRETIME rounded FIELDS 1 a", "*1 :5000000002000"),
    ]);
}

#[test]
fn all_ways_to_read_one_expiry() {
    on_connection(|connection| {
        run(connection, "HSET read a 1", ":1");
        run(connection, "HEXPIRE read 5000 FIELDS 1 a", "*1 :1");
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let end = now.as_secs() as i64 + 5000;
        for (command, expected, distance) in [
            ("HTTL", 5000, 100),
            ("HPTTL", 5000000, 100000),
            ("HEXPIRETIME", end, 100),
            ("HPEXPIRETIME", end * 1000, 100000),
        ] {
            let received = numbers(connection, &format!("{command} read FIELDS 1 a"));
            assert_eq!(received.len(), 1);
            assert!((received[0] - expected).abs() <= distance, "{received:?}");
        }
    });
}

#[test]
fn small_letters() {
    check(&[
        ("hset small a 1", ":1"),
        ("hexpireat small 5000000000 nx fields 1 a", "*1 :1"),
        ("hexpiretime small fields 1 a", "*1 :5000000000"),
        ("hpexpireat small 6000000000000 Xx gT Fields 1 a", "*1 :1"),
        ("hpexpiretime small fields 1 a", "*1 :6000000000000"),
        ("hpersist small fields 1 a", "*1 :1"),
        ("httl small fields 1 a", "*1 :-1"),
        ("hpttl small fields 1 a", "*1 :-1"),
        ("hexpire small 1000 fields 1 a", "*1 :1"),
        ("hpexpire small 0 fields 1 a", "*1 :2"),
    ]);
}

#[test]
fn fields_named_like_options() {
    check(&[
        ("HSET named NX 1 FIELDS 2", ":2"),
        ("HEXPIREAT named 5000000000 FIELDS 2 NX FIELDS", "*2 :1 :1"),
        (
            "HEXPIRETIME named FIELDS 2 FIELDS NX",
            "*2 :5000000000 :5000000000",
        ),
        ("HPERSIST named FIELDS 1 FIELDS", "*1 :1"),
    ]);
}

#[test]
fn replies_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        for (line, reply) in [
            ("HSET resp3 a 1 b 2", ":2"),
            ("HEXPIREAT resp3 5000000000 FIELDS 2 a x", "*2 :1 :-2"),
            ("HEXPIRETIME resp3 FIELDS 3 a b x", "*3 :5000000000 :-1 :-2"),
            ("HTTL no-resp3 FIELDS 1 a", "*1 :-2"),
            ("HGETALL resp3", "%2 $1 a $1 1 $1 b $1 2"),
            ("HPERSIST resp3 FIELDS 2 a b", "*2 :1 :-1"),
        ] {
            run(connection, line, reply);
        }
    });
}

#[test]
fn field_names_of_any_bytes() {
    on_connection(|connection| {
        for (number, field) in [&b""[..], b"a b\r\n", b"\0\xff", &[b'f'; 300]]
            .iter()
            .enumerate()
        {
            let key = format!("bytes-{number}");
            let key = key.as_bytes();
            exchange(
                connection,
                &request(&[b"HSET", key, field, b"1"]),
                b":1\r\n",
            );
            exchange(
                connection,
                &request(&[b"HEXPIREAT", key, b"5000000000", b"FIELDS", b"1", field]),
                b"*1\r\n:1\r\n",
            );
            exchange(
                connection,
                &request(&[b"HEXPIRETIME", key, b"FIELDS", b"1", field]),
                b"*1\r\n:5000000000\r\n",
            );
        }
    });
}
