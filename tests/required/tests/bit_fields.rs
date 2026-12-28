use support::{
    Connection, MISSING, OK, bulk, expect_list, expect_seconds_left, get, on_connection,
    on_connections, run, set,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const NO_EXPIRY: &[u8] = b":-1\r\n";
const EMPTY_LIST: &[u8] = b"*0\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const NOT_RUN: &[u8] = b"*-1\r\n";
const RUN: &[u8] = b"*1\r\n+PONG\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const TYPE: &[u8] = b"-ERR Invalid bitfield type. Use something like i16 u8. Note that u64 is not supported but i64 is.\r\n";
const OFFSET: &[u8] = b"-ERR bit offset is not an integer or out of range\r\n";
const VALUE: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const OVERFLOW: &[u8] = b"-ERR Invalid OVERFLOW type specified\r\n";
const ONLY_GET: &[u8] = b"-ERR BITFIELD_RO only supports the GET subcommand\r\n";
const ARGUMENTS: &[u8] = b"-ERR wrong number of arguments for 'bitfield' command\r\n";
const READ_ONLY_ARGUMENTS: &[u8] = b"-ERR wrong number of arguments for 'bitfield_ro' command\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const BYTES: &[u8] = b"\x12\x34\x56\x78\x9a\xbc\xde\xf0\x80";

fn numbers(text: &str) -> Vec<u8> {
    let words: Vec<_> = text.split_whitespace().collect();
    let mut reply = format!("*{}\r\n", words.len());
    for word in words {
        reply += &match word {
            "none" => "$-1\r\n".into(),
            number => format!(":{number}\r\n"),
        };
    }
    reply.into_bytes()
}

fn check_fields(connection: &mut Connection, key: &str, steps: &[(&str, &str)]) {
    for (operations, reply) in steps {
        println!("{operations}");
        run(
            connection,
            &format!("BITFIELD {key} {operations}"),
            &numbers(reply),
        );
    }
}

#[test]
fn get_fields_of_many_widths() {
    on_connection(|connection| {
        set(connection, b"widths", BYTES);
        let steps = [
            ("GET u8 0", "18"),
            ("get i8 64 Get u8 64", "-128 128"),
            ("GET u1 2 GET u1 3 GET i1 2 GET i1 3", "0 1 0 -1"),
            ("GET u4 4 GET u12 4 GET i5 32", "2 564 -13"),
            (
                "GET u63 0 GET u63 1",
                "655884233731895160 1311768467463790320",
            ),
            (
                "GET i64 0 GET i64 8",
                "1311768467463790320 3771334343958392960",
            ),
            (
                "GET i63 8 GET i64 4",
                "1885667171979196480 2541551405711093512",
            ),
        ];
        check_fields(connection, "widths", &steps);
        for (operations, reply) in steps {
            run(
                connection,
                &format!("BITFIELD_RO widths {operations}"),
                &numbers(reply),
            );
        }
        get(connection, b"widths", &bulk(BYTES));
    });
}

#[test]
fn offsets_counted_in_fields() {
    on_connection(|connection| {
        set(connection, b"counted", BYTES);
        check_fields(
            connection,
            "counted",
            &[
                ("GET u8 #0 GET u8 #1 GET u8 #8", "18 52 128"),
                ("GET u4 #3 GET i5 #2 GET i64 #0", "4 -6 1311768467463790320"),
                ("SET u8 #1 255 INCRBY u4 #1 3 GET u16 #0", "52 5 5631"),
                (
                    "SET u63 #1 1 GET u1 125 GET u8 #15",
                    "2305843009213693952 1 4",
                ),
            ],
        );
        run(connection, "STRLEN counted", b":16\r\n");
    });
}

#[test]
fn get_beyond_the_end() {
    on_connection(|connection| {
        set(connection, b"beyond", BYTES);
        check_fields(
            connection,
            "beyond",
            &[
                ("GET u16 64 GET i16 64 GET i2 71", "32768 -32768 0"),
                ("GET u8 72 GET i64 1000 GET u8 #536870911", "0 0 0"),
                ("GET u8 4294967295 GET i64 4294967295", "0 0"),
            ],
        );
        get(connection, b"beyond", &bulk(BYTES));
    });
}

#[test]
fn get_and_no_operation_create_no_key() {
    on_connection(|connection| {
        for (line, reply) in [
            ("BITFIELD absent", EMPTY_LIST),
            ("BITFIELD_RO absent", EMPTY_LIST),
            ("BITFIELD absent OVERFLOW SAT", EMPTY_LIST),
            ("BITFIELD_RO absent OVERFLOW FAIL", EMPTY_LIST),
            ("BITFIELD absent GET u8 0 GET i64 100", &numbers("0 0")),
            ("BITFIELD_RO absent GET u8 0", &numbers("0")),
        ] {
            println!("{line}");
            run(connection, line, reply);
            run(connection, "EXISTS absent", ZERO);
        }
        run(connection, "SET absent a", OK);
        run(connection, "BITFIELD absent", EMPTY_LIST);
        get(connection, b"absent", &bulk(b"a"));
    });
}

#[test]
fn set_replies_with_the_old_value() {
    on_connection(|connection| {
        check_fields(
            connection,
            "old",
            &[
                ("SET i8 0 -1 GET u8 0 SET i8 0 200 GET i8 0", "0 255 -1 -56"),
                ("SET u8 0 -1 SET u8 0 257 GET u8 0", "200 255 1"),
                ("SET u1 7 0 SET i1 7 1 SET u1 7 2 GET i1 7", "1 0 1 0"),
                (
                    "SET i64 64 -9223372036854775808 GET i64 64",
                    "0 -9223372036854775808",
                ),
                (
                    "SET u63 64 9223372036854775807 GET u63 64",
                    "4611686018427387904 9223372036854775807",
                ),
                (
                    "SET i63 1 -2 GET i63 1 GET i64 0",
                    "0 -2 9223372036854775806",
                ),
            ],
        );
        get(
            connection,
            b"old",
            &bulk(b"\x7f\xff\xff\xff\xff\xff\xff\xfe\xff\xff\xff\xff\xff\xff\xff\xfe"),
        );
    });
}

#[test]
fn fields_over_byte_borders() {
    on_connection(|connection| {
        check_fields(
            connection,
            "borders",
            &[
                (
                    "SET u16 4 65535 GET u8 0 GET u8 8 GET u8 16",
                    "0 15 255 240",
                ),
                ("SET u3 6 2 GET u8 0 GET u8 8", "7 13 127"),
                ("INCRBY i10 7 -5 GET u16 0", "-262 3453"),
            ],
        );
        get(connection, b"borders", &bulk(b"\x0d\x7d\x70"));
        set(connection, b"borders", &[0xff; 10]);
        check_fields(
            connection,
            "borders",
            &[("SET i64 5 0 GET u5 0 GET u11 69", "-1 31 2047")],
        );
        let around = b"\xf8\0\0\0\0\0\0\0\x07\xff";
        get(connection, b"borders", &bulk(around));
    });
}

#[test]
fn writes_grow_the_value_with_zeros() {
    on_connection(|connection| {
        check_fields(connection, "growing", &[("SET u8 0 0", "0")]);
        get(connection, b"growing", &bulk(b"\0"));
        check_fields(
            connection,
            "growing",
            &[("INCRBY u8 #2 5 SET u4 30 0", "5 0")],
        );
        get(connection, b"growing", &bulk(b"\0\0\x05\0\0"));
        check_fields(
            connection,
            "growing",
            &[("SET i64 7999993 1 GET i64 7999993", "0 1")],
        );
        run(connection, "STRLEN growing", b":1000008\r\n");
        run(connection, "SET growing 10", OK);
        check_fields(connection, "growing", &[("INCRBY u8 0 1", "50")]);
        run(connection, "INCR growing", b":21\r\n");
    });
}

#[test]
fn overflow_wraps_around() {
    on_connection(|connection| {
        let steps = [
            ("SET u8 0 250 INCRBY u8 0 10 INCRBY u8 0 -5", "0 4 255"),
            ("SET i8 0 120 INCRBY i8 0 10 INCRBY i8 0 -10", "-1 -126 120"),
            ("INCRBY i8 0 1000 INCRBY i8 0 -1000", "96 120"),
            (
                "SET u1 0 1 INCRBY u1 0 1 INCRBY i1 0 1 INCRBY i1 0 1",
                "0 0 -1 0",
            ),
            (
                "SET i64 64 9223372036854775807 INCRBY i64 64 1 INCRBY i64 64 -1",
                "0 -9223372036854775808 9223372036854775807",
            ),
            (
                "SET u63 64 9223372036854775807 INCRBY u63 64 1 INCRBY u63 64 -1",
                "4611686018427387903 0 9223372036854775807",
            ),
        ];
        check_fields(connection, "wrap", &steps);
        run(connection, "DEL wrap", ONE);
        for (operations, reply) in steps {
            let operations = format!("OVERFLOW WRAP {operations}");
            check_fields(connection, "wrap", &[(&operations, reply)]);
        }
    });
}

#[test]
fn overflow_stops_at_the_limits() {
    on_connection(|connection| {
        check_fields(
            connection,
            "limits",
            &[
                (
                    "OVERFLOW SAT INCRBY u8 0 300 INCRBY u8 0 -1 INCRBY u8 0 -300",
                    "255 254 0",
                ),
                (
                    "overflow sat INCRBY i8 0 300 INCRBY i8 0 -1 INCRBY i8 0 -300",
                    "127 126 -128",
                ),
                (
                    "OVERFLOW SAT SET u8 0 300 SET u8 0 0 SET u8 0 -5 GET u8 0",
                    "128 255 0 255",
                ),
                (
                    "OVERFLOW SAT SET i8 0 200 SET i8 0 -200 GET i8 0",
                    "-1 127 -128",
                ),
                (
                    "OVERFLOW SAT INCRBY u1 0 5 INCRBY i1 0 5 INCRBY i1 0 -5",
                    "1 0 -1",
                ),
                (
                    "OVERFLOW SAT SET i64 64 9223372036854775807 INCRBY i64 64 1",
                    "0 9223372036854775807",
                ),
                (
                    "OVERFLOW SAT SET i64 64 -9223372036854775808 INCRBY i64 64 -1",
                    "9223372036854775807 -9223372036854775808",
                ),
                (
                    "OVERFLOW SAT SET u63 64 9223372036854775807 INCRBY u63 64 1",
                    "4611686018427387904 9223372036854775807",
                ),
                ("OVERFLOW SAT INCRBY u63 64 -9223372036854775808", "0"),
            ],
        );
    });
}

#[test]
fn overflow_fails_but_still_grows_the_value() {
    on_connection(|connection| {
        check_fields(
            connection,
            "fail",
            &[
                (
                    "OVERFLOW FAIL SET u8 0 300 SET u8 0 -5 GET u8 0",
                    "none none 0",
                ),
                (
                    "OVERFLOW FAIL INCRBY u8 0 255 INCRBY u8 0 1 GET u8 0",
                    "255 none 255",
                ),
                ("OVERFLOW FAIL INCRBY u8 0 -256 INCRBY u8 0 -255", "none 0"),
                (
                    "OVERFLOW FAIL INCRBY i8 0 127 INCRBY i8 0 1 GET i8 0",
                    "127 none 127",
                ),
                (
                    "OVERFLOW FAIL INCRBY i8 0 -256 INCRBY i8 0 -255",
                    "none -128",
                ),
                (
                    "OVERFLOW FAIL SET i8 0 200 SET i8 0 -129 SET i8 0 5",
                    "none none -128",
                ),
                (
                    "OVERFLOW FAIL SET i64 64 9223372036854775807 INCRBY i64 64 1",
                    "0 none",
                ),
                (
                    "OVERFLOW FAIL SET i64 64 -9223372036854775808 INCRBY i64 64 -1",
                    "9223372036854775807 none",
                ),
                (
                    "OVERFLOW FAIL SET u63 64 9223372036854775807 INCRBY u63 64 1",
                    "4611686018427387904 none",
                ),
            ],
        );
        check_fields(
            connection,
            "grown",
            &[("OVERFLOW FAIL SET u8 0 300", "none")],
        );
        get(connection, b"grown", &bulk(b"\0"));
        check_fields(
            connection,
            "grown",
            &[("OVERFLOW FAIL INCRBY u8 16 300", "none")],
        );
        get(connection, b"grown", &bulk(b"\0\0\0"));
    });
}

#[test]
fn overflow_applies_to_what_follows() {
    on_connection(|connection| {
        check_fields(
            connection,
            "follows",
            &[
                (
                    "INCRBY u8 0 256 OVERFLOW SAT INCRBY u8 0 256 OVERFLOW FAIL INCRBY u8 0 1 GET u8 0 OVERFLOW WRAP INCRBY u8 0 1",
                    "0 255 none 255 0",
                ),
                (
                    "OVERFLOW FAIL OVERFLOW SAT INCRBY u8 0 300 INCRBY u8 8 300",
                    "255 255",
                ),
                ("INCRBY u8 0 1 INCRBY u8 8 2 OVERFLOW FAIL", "0 1"),
            ],
        );
    });
}

#[test]
fn an_expiry_is_kept() {
    on_connection(|connection| {
        run(connection, "SET kept hey EX 5000", OK);
        check_fields(
            connection,
            "kept",
            &[("SET u8 0 72 INCRBY u8 32 33", "104 33")],
        );
        get(connection, b"kept", &bulk(b"Hey\0!"));
        expect_seconds_left(connection, "kept", 5000);
        check_fields(connection, "kept-new", &[("SET u8 0 72", "0")]);
        run(connection, "TTL kept-new", NO_EXPIRY);
    });
}

#[test]
fn watched_key() {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        for (line, reply, changes) in [
            ("BITFIELD watched GET u8 0", &*numbers("0"), false),
            ("BITFIELD watched", EMPTY_LIST, false),
            ("BITFIELD watched SET u8 0 65", &numbers("0"), true),
            ("BITFIELD watched GET u8 0", &numbers("65"), false),
            ("BITFIELD_RO watched GET u8 0", &numbers("65"), false),
            ("BITFIELD watched INCRBY u8 0 1", &numbers("66"), true),
            ("BITFIELD watched SET u8 0 66", &numbers("66"), false),
            ("BITFIELD watched INCRBY u8 0 0", &numbers("66"), false),
            (
                "BITFIELD watched OVERFLOW FAIL INCRBY u8 0 300",
                &numbers("none"),
                false,
            ),
            (
                "BITFIELD watched OVERFLOW FAIL INCRBY u8 8 300",
                &numbers("none"),
                true,
            ),
            ("BITFIELD watched SET u8 0 1 GET u64 0", TYPE, false),
        ] {
            println!("{line}");
            run(watcher, "WATCH watched", OK);
            run(other, line, reply);
            run(watcher, "MULTI", OK);
            run(watcher, "PING", QUEUED);
            run(watcher, "EXEC", if changes { NOT_RUN } else { RUN });
        }
    });
}

#[test]
fn inside_multi() {
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        for line in [
            "BITFIELD multi SET u8 0 65 INCRBY u8 0 1",
            "GET multi",
            "BITFIELD multi SET u8 0 1 GET u64 0",
            "BITFIELD_RO multi GET u8 0",
        ] {
            run(connection, line, QUEUED);
        }
        let replies = [
            b"*4\r\n",
            &*numbers("0 66"),
            &bulk(b"B"),
            TYPE,
            &numbers("66"),
        ];
        run(connection, "EXEC", &replies.concat());
        get(connection, b"multi", &bulk(b"B"));
    });
}

#[test]
fn errors_change_nothing() {
    on_connection(|connection| {
        run(connection, "BITFIELD", ARGUMENTS);
        run(connection, "BITFIELD_RO", READ_ONLY_ARGUMENTS);
        run(connection, "SET errors a", OK);
        run(connection, "RPUSH errors-list a", ONE);
        for (operations, reply) in [
            ("GET", SYNTAX),
            ("GET u8", SYNTAX),
            ("SET u8 0", SYNTAX),
            ("INCRBY u8 0", SYNTAX),
            ("OVERFLOW", SYNTAX),
            ("NOPE u8 0", SYNTAX),
            ("GET u64 0", TYPE),
            ("GET i65 0", TYPE),
            ("GET u0 0", TYPE),
            ("GET i0 0", TYPE),
            ("GET U8 0", TYPE),
            ("GET x8 0", TYPE),
            ("GET 8 0", TYPE),
            ("GET u 0", TYPE),
            ("GET u08 0", TYPE),
            ("GET  0", TYPE),
            ("GET u8 -1", OFFSET),
            ("GET u8 x", OFFSET),
            ("GET u8 #", OFFSET),
            ("GET u8 #-1", OFFSET),
            ("GET u8 4294967296", OFFSET),
            ("GET u8 #536870912", OFFSET),
            ("SET u8 0 x", VALUE),
            ("SET u8 0 1.5", VALUE),
            ("SET i64 0 9223372036854775808", VALUE),
            ("INCRBY u8 0 x", VALUE),
            ("OVERFLOW NOPE", OVERFLOW),
        ] {
            println!("{operations}");
            for key in ["errors", "errors-none", "errors-list"] {
                let line = format!("BITFIELD {key} SET u8 0 66 {operations}");
                run(connection, &line, reply);
            }
        }
        get(connection, b"errors", &bulk(b"a"));
        get(connection, b"errors-none", MISSING);
        expect_list(connection, b"errors-list", &["a"]);
    });
}

#[test]
fn wrong_type_and_writes_in_the_read_only_command() {
    on_connection(|connection| {
        run(connection, "SET refused a", OK);
        run(connection, "RPUSH refused-list a", ONE);
        for (line, reply) in [
            ("BITFIELD refused-list", WRONG_TYPE),
            ("BITFIELD refused-list GET u8 0", WRONG_TYPE),
            ("BITFIELD refused-list SET u8 0 1", WRONG_TYPE),
            ("BITFIELD_RO refused-list", WRONG_TYPE),
            ("BITFIELD_RO refused-list GET u8 0", WRONG_TYPE),
            ("BITFIELD_RO refused-list SET u8 0 1", ONLY_GET),
            ("BITFIELD_RO refused SET u8 0 1", ONLY_GET),
            ("BITFIELD_RO refused INCRBY u8 0 1", ONLY_GET),
            ("BITFIELD_RO refused GET u8 0 SET u8 0 1", ONLY_GET),
            ("BITFIELD_RO refused SET u8 0 x", VALUE),
            ("BITFIELD_RO refused GET u64 0", TYPE),
            ("BITFIELD_RO refused OVERFLOW SAT GET u8 0", &numbers("97")),
        ] {
            println!("{line}");
            run(connection, line, reply);
        }
        get(connection, b"refused", &bulk(b"a"));
        expect_list(connection, b"refused-list", &["a"]);
    });
}
