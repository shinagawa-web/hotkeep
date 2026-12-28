use support::{
    Connection, OK, check, exchange, expect_seconds_left, on_connection, on_connections, request,
    run,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const REFUSED: &[u8] = b"*-1\r\n";
const PONG: &[u8] = b"*1\r\n+PONG\r\n";
const NOT_WITH_NX: &[u8] =
    b"-ERR NX and XX, GT or LT options at the same time are not compatible\r\n";
const GT_AND_LT: &[u8] = b"-ERR GT and LT options at the same time are not compatible\r\n";
const UNKNOWN: &[u8] = b"-ERR Unsupported option text\r\n";
const NO_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const LARGEST: &str = "9223372036854775807";
const COMMANDS: [Command; 4] = [
    Command {
        name: "EXPIRE",
        near: "5000",
        far: "9000",
        past: "-1",
    },
    Command {
        name: "PEXPIRE",
        near: "5000000",
        far: "9000000",
        past: "-1",
    },
    Command {
        name: "EXPIREAT",
        near: "5000000000",
        far: "9000000000",
        past: "1",
    },
    Command {
        name: "PEXPIREAT",
        near: "5000000000001",
        far: "9000000000001",
        past: "1",
    },
];

struct Command {
    name: &'static str,
    near: &'static str,
    far: &'static str,
    past: &'static str,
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
    fn line(&self, key: &str, time: &str, options: &str) -> String {
        let time = match time {
            "near" => self.near,
            "far" => self.far,
            "past" => self.past,
            other => other,
        };
        format!("{} {key} {time} {options}", self.name)
    }

    fn start(&self, connection: &mut Connection, key: &str, state: State) {
        run(connection, &format!("SET {key} value"), OK);
        match state {
            Missing => run(connection, &format!("DEL {key}"), ONE),
            Forever => {}
            Near => run(
                connection,
                &format!("{} {key} {}", self.name, self.near),
                ONE,
            ),
            Far => run(
                connection,
                &format!("{} {key} {}", self.name, self.far),
                ONE,
            ),
        }
    }

    fn expect(&self, connection: &mut Connection, key: &str, state: State) {
        let time = match state {
            Missing => return run(connection, &format!("TTL {key}"), b":-2\r\n"),
            Forever => return run(connection, &format!("TTL {key}"), b":-1\r\n"),
            Near => self.near,
            Far => self.far,
        };
        let reply = format!(":{time}\r\n");
        match self.name {
            "EXPIREAT" => run(connection, &format!("EXPIRETIME {key}"), reply.as_bytes()),
            "PEXPIREAT" => run(connection, &format!("PEXPIRETIME {key}"), reply.as_bytes()),
            _ => expect_seconds_left(connection, key, if state == Near { 5000 } else { 9000 }),
        }
    }
}

fn check_options(key: &str, options: &[&str], cases: &[(State, &str, State)]) {
    on_connection(|connection| {
        for command in &COMMANDS {
            for option in options {
                for (start, time, end) in cases {
                    let line = command.line(key, time, option);
                    println!("{start:?}, {line}");
                    command.start(connection, key, *start);
                    let same = start == end;
                    run(connection, &line, if same { ZERO } else { ONE });
                    command.expect(connection, key, *end);
                    if *end != Missing {
                        run(connection, &format!("GET {key}"), b"$5\r\nvalue\r\n");
                    }
                }
            }
        }
    });
}

fn check_errors(key: &str, cases: &[(&str, &str, &[u8])]) {
    on_connection(|connection| {
        for command in &COMMANDS {
            for state in [Near, Forever, Missing] {
                command.start(connection, key, state);
                for (time, options, error) in cases {
                    let line = command.line(key, time, options);
                    println!("{state:?}, {line}");
                    run(connection, &line, error);
                }
                command.expect(connection, key, state);
            }
        }
    });
}

fn check_watched(key: &str, start: State, time: &str, option: &str, result: &[u8]) {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        for command in &COMMANDS {
            command.start(other, key, start);
            run(watcher, &format!("WATCH {key}"), OK);
            let line = command.line(key, time, option);
            println!("{start:?}, {line}");
            run(other, &line, if result == REFUSED { ONE } else { ZERO });
            run(watcher, "MULTI", OK);
            run(watcher, "PING", QUEUED);
            run(watcher, "EXEC", result);
        }
    });
}

#[test]
fn nx_sets_only_the_first_expiry() {
    check_options(
        "nx",
        &["NX"],
        &[
            (Forever, "near", Near),
            (Near, "far", Near),
            (Far, "near", Far),
        ],
    );
}

#[test]
fn xx_changes_only_an_expiry() {
    check_options(
        "xx",
        &["XX"],
        &[
            (Forever, "near", Forever),
            (Near, "far", Far),
            (Far, "near", Near),
        ],
    );
}

#[test]
fn gt_never_changes_a_key_without_expiry() {
    check_options(
        "gt",
        &["GT", "XX GT", "GT XX"],
        &[
            (Forever, "far", Forever),
            (Near, "far", Far),
            (Far, "near", Far),
        ],
    );
}

#[test]
fn lt_takes_no_expiry_for_the_latest() {
    check_options(
        "lt",
        &["LT"],
        &[
            (Forever, "far", Far),
            (Near, "far", Near),
            (Far, "near", Near),
        ],
    );
}

#[test]
fn xx_and_lt_together() {
    check_options(
        "xx-lt",
        &["XX LT", "LT XX"],
        &[
            (Forever, "near", Forever),
            (Near, "far", Near),
            (Far, "near", Near),
        ],
    );
}

#[test]
fn missing_keys() {
    check_options(
        "missing",
        &["NX", "XX", "GT", "LT", "XX GT", "XX LT"],
        &[(Missing, "near", Missing), (Missing, "past", Missing)],
    );
}

#[test]
fn times_in_the_past_delete_when_the_option_allows() {
    check_options(
        "past-nx",
        &["NX"],
        &[(Forever, "past", Missing), (Near, "past", Near)],
    );
    check_options(
        "past-xx",
        &["XX", "XX LT"],
        &[(Forever, "past", Forever), (Near, "past", Missing)],
    );
    check_options(
        "past-gt",
        &["GT"],
        &[(Forever, "past", Forever), (Near, "past", Near)],
    );
    check_options(
        "past-lt",
        &["LT"],
        &[(Forever, "past", Missing), (Near, "past", Missing)],
    );
}

#[test]
fn the_same_time_is_neither_later_nor_earlier() {
    check(&[
        ("SET same value", OK),
        ("PEXPIREAT same 5000000000000", ONE),
        ("PEXPIREAT same 5000000000000 GT", ZERO),
        ("PEXPIREAT same 5000000000000 LT", ZERO),
        ("EXPIREAT same 5000000000 GT", ZERO),
        ("EXPIREAT same 5000000000 LT", ZERO),
        ("PEXPIREAT same 5000000000000 XX", ONE),
        ("PEXPIREAT same 5000000000001 LT", ZERO),
        ("PEXPIREAT same 5000000000001 GT", ONE),
        ("EXPIREAT same 5000000000 GT", ZERO),
        ("EXPIREAT same 5000000000 LT", ONE),
        ("PEXPIRETIME same", b":5000000000000\r\n"),
    ]);
}

#[test]
fn the_largest_time() {
    let line = |option: &str| format!("PEXPIREAT largest {LARGEST} {option}");
    check(&[
        ("SET largest value", OK),
        (&line("GT"), ZERO),
        (&line("LT"), ONE),
        (&line("GT"), ZERO),
        (&line("LT"), ZERO),
        ("PEXPIRETIME largest", b":9223372036854775807\r\n"),
        ("PEXPIREAT largest 9223372036854775806 LT", ONE),
        ("PEXPIRETIME largest", b":9223372036854775806\r\n"),
    ]);
}

#[test]
fn the_same_option_twice() {
    check_options(
        "twice-nx",
        &["NX NX", "NX nx NX"],
        &[(Forever, "near", Near), (Near, "far", Near)],
    );
    check_options(
        "twice-xx",
        &["XX XX"],
        &[(Forever, "near", Forever), (Near, "far", Far)],
    );
    check_options(
        "twice-gt",
        &["GT GT", "GT XX GT XX"],
        &[(Forever, "far", Forever), (Near, "far", Far)],
    );
    check_options(
        "twice-lt",
        &["LT LT"],
        &[(Forever, "far", Far), (Near, "far", Near)],
    );
}

#[test]
fn small_letters() {
    check_options("small-nx", &["nx", "Nx"], &[(Forever, "near", Near)]);
    check_options("small-xx", &["xx", "xX"], &[(Forever, "near", Forever)]);
    check_options("small-gt", &["gt", "xx Gt"], &[(Near, "far", Far)]);
    check_options("small-lt", &["lt", "lT"], &[(Forever, "far", Far)]);
    check(&[
        ("SET small value", OK),
        ("expireat small 5000000000 nx", ONE),
        ("pexpireat small 6000000000000 nx", ZERO),
        ("expiretime small", b":5000000000\r\n"),
    ]);
}

#[test]
fn options_that_exclude_each_other() {
    check_errors(
        "excluded",
        &[
            ("far", "NX XX", NOT_WITH_NX),
            ("far", "XX NX", NOT_WITH_NX),
            ("far", "NX GT", NOT_WITH_NX),
            ("far", "LT NX", NOT_WITH_NX),
            ("far", "nx lt", NOT_WITH_NX),
            ("far", "GT LT", GT_AND_LT),
            ("far", "LT XX GT", GT_AND_LT),
            ("far", "NX GT LT", NOT_WITH_NX),
            ("past", "NX XX", NOT_WITH_NX),
            ("past", "GT LT", GT_AND_LT),
        ],
    );
}

#[test]
fn unknown_options() {
    check_errors(
        "unknown",
        &[
            ("far", "text", UNKNOWN),
            ("far", "NX text", UNKNOWN),
            ("far", "text NX", UNKNOWN),
            ("far", "text other", UNKNOWN),
            ("far", "N", b"-ERR Unsupported option N\r\n"),
            ("far", "NXX", b"-ERR Unsupported option NXX\r\n"),
            ("far", "10", b"-ERR Unsupported option 10\r\n"),
            ("far", "", b"-ERR Unsupported option \r\n"),
            ("past", "Text", b"-ERR Unsupported option Text\r\n"),
        ],
    );
}

#[test]
fn order_of_the_errors() {
    check_errors(
        "order",
        &[
            ("far", "NX XX text", UNKNOWN),
            ("far", "GT LT text", UNKNOWN),
            ("abc", "text", UNKNOWN),
            (LARGEST, "text", UNKNOWN),
            ("abc", "NX XX", NOT_WITH_NX),
            ("abc", "GT LT", GT_AND_LT),
            ("abc", "NX", NO_NUMBER),
            ("1.5", "GT", NO_NUMBER),
            ("9223372036854775808", "XX", NO_NUMBER),
        ],
    );
    on_connection(|connection| {
        for name in ["expire", "pexpire", "expireat"] {
            let error = format!("-ERR invalid expire time in '{name}' command\r\n");
            for option in ["NX", "XX", "GT", "LT"] {
                let line = format!("{name} order-missing {LARGEST} {option}");
                run(connection, &line, error.as_bytes());
            }
        }
    });
}

#[test]
fn keys_of_other_types() {
    check(&[
        ("RPUSH list a", ONE),
        ("EXPIREAT list 5000000000 XX", ZERO),
        ("EXPIREAT list 5000000000 NX", ONE),
        ("EXPIREAT list 6000000000 GT", ONE),
        ("EXPIRETIME list", b":6000000000\r\n"),
        ("HSET hash field value", ONE),
        ("EXPIREAT hash 5000000000 LT", ONE),
        ("PEXPIREAT hash 1 XX", ONE),
        ("EXISTS hash", ZERO),
    ]);
}

#[test]
fn after_the_expiry_is_removed() {
    check(&[
        ("SET removed value EX 5000", OK),
        ("PERSIST removed", ONE),
        ("EXPIREAT removed 5000000000 XX", ZERO),
        ("EXPIREAT removed 5000000000 NX", ONE),
        ("SET removed value", OK),
        ("EXPIREAT removed 6000000000 GT", ZERO),
        ("EXPIREAT removed 6000000000 LT", ONE),
        ("EXPIRETIME removed", b":6000000000\r\n"),
    ]);
}

#[test]
fn inside_multi() {
    on_connection(|connection| {
        run(connection, "SET multi value", OK);
        run(connection, "MULTI", OK);
        for line in [
            "EXPIREAT multi 5000000000 XX",
            "EXPIREAT multi 5000000000 NX",
            "PEXPIREAT multi 6000000000000 GT",
            "EXPIREAT multi 7000000000 GT LT",
            "EXPIREAT multi 7000000000 text",
            "EXPIRETIME multi",
            "EXPIRE multi -1 LT",
            "PEXPIRE multi 5000000 NX",
        ] {
            run(connection, line, QUEUED);
        }
        let replies = [
            b"*8\r\n",
            ZERO,
            ONE,
            ONE,
            GT_AND_LT,
            UNKNOWN,
            b":6000000000\r\n",
            ONE,
            ZERO,
        ];
        exchange(connection, &request(&[b"EXEC"]), &replies.concat());
    });
}

#[test]
fn watch_sees_a_changed_expiry() {
    check_watched("watch-nx", Forever, "near", "NX", REFUSED);
    check_watched("watch-xx", Near, "near", "XX", REFUSED);
    check_watched("watch-gt", Near, "far", "GT", REFUSED);
    check_watched("watch-lt", Far, "near", "LT", REFUSED);
    check_watched("watch-past", Near, "past", "LT", REFUSED);
}

#[test]
fn watch_sees_nothing_when_the_option_forbids() {
    check_watched("unseen-nx", Near, "far", "NX", PONG);
    check_watched("unseen-xx", Forever, "near", "XX", PONG);
    check_watched("unseen-gt", Forever, "far", "GT", PONG);
    check_watched("unseen-lt", Near, "far", "LT", PONG);
    check_watched("unseen-past", Near, "past", "GT", PONG);
    check_watched("unseen-missing", Missing, "near", "NX", PONG);
}
