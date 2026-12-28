use support::{Connection, OK, on_connection, run};

const SETTING: [&str; 4] = ["HEXPIRE", "HPEXPIRE", "HEXPIREAT", "HPEXPIREAT"];
const READING: [&str; 4] = ["HTTL", "HPTTL", "HEXPIRETIME", "HPEXPIRETIME"];
const LARGEST: &str = "9223372036854775807";
const ONE: &[u8] = b":1\r\n";
const FIELD_COUNT: &str =
    "ERR numfields should be greater than 0 and match the provided number of fields";
const NO_NUMBER: &str = "ERR value is not an integer or out of range";
const NOT_WITH_NX: &str = "ERR NX and XX, GT or LT options at the same time are not compatible";
const GT_AND_LT: &str = "ERR GT and LT options at the same time are not compatible";
const SYNTAX: &str = "ERR syntax error";
const WRONG_TYPE: &str = "WRONGTYPE Operation against a key holding the wrong kind of value";
const UNKNOWN: &str = "ERR Unsupported option EXTRA";
const BAD_NUMBERS: [&str; 10] = [
    "abc",
    "",
    "1.5",
    "1e3",
    "+10",
    "010",
    "-0",
    "10s",
    "9223372036854775808",
    "-9223372036854775809",
];

fn argument_count(command: &str) -> String {
    format!(
        "ERR wrong number of arguments for '{}' command",
        command.to_lowercase()
    )
}

fn invalid_time(command: &str) -> String {
    format!(
        "ERR invalid expire time in '{}' command",
        command.to_lowercase()
    )
}

fn refused(connection: &mut Connection, line: &str, error: &str) {
    println!("{line}");
    run(connection, line, format!("-{error}\r\n").as_bytes());
}

fn check_refused(name: &str, commands: &[&str], cases: &[(&str, &str)]) {
    on_connection(|connection| {
        let hash = format!("{name}-hash");
        let string = format!("{name}-string");
        let missing = format!("{name}-missing");
        run(connection, &format!("HSET {hash} a 1"), ONE);
        let set = format!("HEXPIREAT {hash} 5000000000 FIELDS 1 a");
        run(connection, &set, b"*1\r\n:1\r\n");
        run(connection, &format!("SET {string} value"), OK);
        for command in commands {
            for (arguments, error) in cases {
                let error = match *error {
                    "count" => argument_count(command),
                    "time" => invalid_time(command),
                    other => other.into(),
                };
                for key in [&hash, &string, &missing] {
                    refused(connection, &format!("{command} {key} {arguments}"), &error);
                }
            }
        }
        let read = format!("HEXPIRETIME {hash} FIELDS 1 a");
        run(connection, &read, b"*1\r\n:5000000000\r\n");
        run(connection, &format!("EXISTS {missing}"), b":0\r\n");
    });
}

#[test]
fn too_few_arguments() {
    let cases = [
        ("10", "count"),
        ("10 FIELDS", "count"),
        ("10 FIELDS 1", "count"),
        ("abc FIELDS 1", "count"),
    ];
    check_refused("few-set", &SETTING, &cases);
    let cases = [("FIELDS", "count"), ("FIELDS 1", "count")];
    check_refused("few-read", &READING, &cases);
    check_refused("few-persist", &["HPERSIST"], &cases);
    on_connection(|connection| {
        for command in SETTING.iter().chain(&READING).chain(&["HPERSIST"]) {
            refused(connection, command, &argument_count(command));
            refused(
                connection,
                &format!("{command} few"),
                &argument_count(command),
            );
        }
    });
}

#[test]
fn wrong_numbers_of_fields() {
    let counts = ["2 a", "1 a b", "0 a", "-1 a", "2147483648 a"];
    let cases = |start: &str| counts.map(|count| format!("{start}FIELDS {count}"));
    for (name, commands, start, error) in [
        ("fields-set", &SETTING[..], "5000000 ", FIELD_COUNT),
        ("fields-option", &SETTING, "5000000 NX ", FIELD_COUNT),
        ("fields-read", &READING, "", SYNTAX),
        ("fields-persist", &["HPERSIST"], "", FIELD_COUNT),
    ] {
        let cases = cases(start);
        let cases = cases.each_ref().map(|case| (case.as_str(), error));
        check_refused(name, commands, &cases);
    }
}

#[test]
fn numbers_of_fields_that_are_no_numbers() {
    for (name, commands, start) in [
        ("no-count-set", &SETTING[..], "5000000 "),
        ("no-count-read", &READING, ""),
        ("no-count-persist", &["HPERSIST"], ""),
    ] {
        let cases = BAD_NUMBERS.map(|number| format!("{start}FIELDS {number} a"));
        let cases = cases.each_ref().map(|case| (case.as_str(), NO_NUMBER));
        check_refused(name, commands, &cases);
    }
}

#[test]
fn times_that_are_no_numbers() {
    let cases = BAD_NUMBERS.map(|number| format!("{number} FIELDS 1 a"));
    let cases = cases.each_ref().map(|case| (case.as_str(), NO_NUMBER));
    check_refused("no-time", &SETTING, &cases);
}

#[test]
fn negative_times() {
    let cases = [
        ("-1 FIELDS 1 a", "time"),
        ("-1000 XX FIELDS 1 a", "time"),
        ("-9223372036854775808 FIELDS 1 a", "time"),
    ];
    check_refused("negative", &SETTING, &cases);
}

#[test]
fn times_that_are_too_large() {
    let largest = format!("{LARGEST} FIELDS 1 a");
    let largest = (largest.as_str(), "time");
    let too_large = ("9223372036854776 FIELDS 1 a", "time");
    let with_now = ("9223372036854775 FIELDS 1 a", "time");
    check_refused("large", &SETTING[..3], &[largest]);
    check_refused("large-seconds", &["HEXPIRE"], &[too_large, with_now]);
    check_refused("large-end", &["HEXPIREAT"], &[too_large]);
}

#[test]
fn largest_times() {
    on_connection(|connection| {
        run(connection, "HSET largest a 1", ONE);
        for (command, time, read) in [
            ("HPEXPIREAT", LARGEST, "HPEXPIRETIME"),
            ("HEXPIREAT", "9223372036854775", "HEXPIRETIME"),
        ] {
            let set = format!("{command} largest {time} FIELDS 1 a");
            run(connection, &set, b"*1\r\n:1\r\n");
            let reply = format!("*1\r\n:{time}\r\n");
            let read = format!("{read} largest FIELDS 1 a");
            run(connection, &read, reply.as_bytes());
        }
        run(connection, "HGET largest a", b"$1\r\n1\r\n");
    });
}

#[test]
fn options_that_exclude_each_other() {
    let cases = [
        ("5000000 NX XX FIELDS 1 a", NOT_WITH_NX),
        ("5000000 XX NX FIELDS 1 a", NOT_WITH_NX),
        ("5000000 NX GT FIELDS 1 a", NOT_WITH_NX),
        ("5000000 LT NX FIELDS 1 a", NOT_WITH_NX),
        ("5000000 LT XX NX FIELDS 1 a", NOT_WITH_NX),
        ("5000000 GT LT FIELDS 1 a", GT_AND_LT),
        ("5000000 LT GT FIELDS 1 a", GT_AND_LT),
    ];
    check_refused("exclude", &SETTING, &cases);
}

#[test]
fn unknown_options() {
    let cases = [
        ("5000000 EXTRA FIELDS 1 a", UNKNOWN),
        ("5000000 NX EXTRA FIELDS 1 a", UNKNOWN),
        ("5000000 EXTRA NX FIELDS 1 a", UNKNOWN),
        ("5000000 FIELDS 1 a NX", FIELD_COUNT),
    ];
    check_refused("unknown", &SETTING, &cases);
    check_refused("unknown-read", &READING, &[("EXTRA 1 a", SYNTAX)]);
    check_refused("unknown-persist", &["HPERSIST"], &[("EXTRA 1 a", SYNTAX)]);
}

#[test]
fn order_of_the_errors() {
    let cases = [
        ("abc EXTRA FIELDS 2 a", UNKNOWN),
        ("-1 GT LT EXTRA FIELDS 1 a", UNKNOWN),
        ("abc NX XX FIELDS 2 a", NOT_WITH_NX),
        ("-1 GT LT FIELDS 2 a", GT_AND_LT),
        ("abc FIELDS 2 a", FIELD_COUNT),
        ("-1 FIELDS 0 a", FIELD_COUNT),
    ];
    check_refused("order", &SETTING, &cases);
}

#[test]
fn wrong_types() {
    on_connection(|connection| {
        run(connection, "SET type-string value", OK);
        run(connection, "RPUSH type-list value", ONE);
        run(connection, "SADD type-set value", ONE);
        run(connection, "ZADD type-sorted-set 1 value", ONE);
        for key in ["type-string", "type-list", "type-set", "type-sorted-set"] {
            for command in SETTING {
                for arguments in ["5000000", "0", "5000000 NX", "5000000 XX LT"] {
                    let line = format!("{command} {key} {arguments} FIELDS 1 a");
                    refused(connection, &line, WRONG_TYPE);
                }
            }
            for command in READING.iter().chain(&["HPERSIST"]) {
                let line = format!("{command} {key} FIELDS 2 a b");
                refused(connection, &line, WRONG_TYPE);
            }
            run(connection, &format!("EXISTS {key}"), ONE);
        }
    });
}
