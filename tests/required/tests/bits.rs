use support::{
    Connection, MISSING, OK, bulk, check, exchange, expect_seconds_left, get, on_connection,
    on_connections, request, run, set, then_disconnect,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const NOWHERE: &[u8] = b":-1\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const BAD_OFFSET: &[u8] = b"-ERR bit offset is not an integer or out of range\r\n";
const BAD_BIT: &[u8] = b"-ERR bit is not an integer or out of range\r\n";
const NOT_ZERO_OR_ONE: &[u8] = b"-ERR The bit argument must be 1 or 0.\r\n";
const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const MEGABYTE: usize = 1024 * 1024;

fn check_numbers(connection: &mut Connection, steps: &[(&str, i64)]) {
    for (line, number) in steps {
        println!("{line}");
        run(connection, line, format!(":{number}\r\n").as_bytes());
    }
}

fn check_value(key: &str, value: &[u8], steps: &[(&str, i64)]) {
    on_connection(|connection| {
        set(connection, key.as_bytes(), value);
        check_numbers(connection, steps);
        get(connection, key.as_bytes(), &bulk(value));
    });
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

#[test]
fn set_and_read_bits_in_order() {
    on_connection(|connection| {
        let key = b"order";
        for (offset, value) in [
            (7, b"\x01"),
            (0, b"\x81"),
            (1, b"\xc1"),
            (6, b"\xc3"),
            (3, b"\xd3"),
        ] {
            run(connection, &format!("SETBIT order {offset} 1"), ZERO);
            get(connection, key, &bulk(value));
        }
        for (offset, bit) in [1, 1, 0, 1, 0, 0, 1, 1].into_iter().enumerate() {
            check_numbers(connection, &[(&format!("GETBIT order {offset}"), bit)]);
        }
        run(connection, "TYPE order", b"+string\r\n");
    });
}

#[test]
fn setbit_answers_the_bit_before() {
    check(&[
        ("SETBIT before 9 1", ZERO),
        ("SETBIT before 9 1", ONE),
        ("setbit before 9 0", ONE),
        ("SETBIT before 9 0", ZERO),
        ("getbit before 9", ZERO),
        ("GET before", b"$2\r\n\0\0\r\n"),
    ]);
}

#[test]
fn setbit_grows_with_zero_bytes() {
    check(&[
        ("SETBIT grow 0 0", ZERO),
        ("GET grow", b"$1\r\n\0\r\n"),
        ("SETBIT grow 8 0", ZERO),
        ("GET grow", b"$2\r\n\0\0\r\n"),
        ("SETBIT grow 39 1", ZERO),
        ("GET grow", b"$5\r\n\0\0\0\0\x01\r\n"),
        ("SETBIT grow 3 1", ZERO),
        ("GET grow", b"$5\r\n\x10\0\0\0\x01\r\n"),
    ]);
}

#[test]
fn getbit_beyond_the_end_and_on_a_missing_key() {
    check(&[
        ("GETBIT absent 0", ZERO),
        ("GETBIT absent 4294967295", ZERO),
        ("EXISTS absent", ZERO),
        ("SETBIT beyond 7 1", ZERO),
        ("GETBIT beyond 7", ONE),
        ("GETBIT beyond 8", ZERO),
        ("GETBIT beyond 4294967295", ZERO),
        ("STRLEN beyond", ONE),
    ]);
}

#[test]
fn setbit_keeps_the_expiry() {
    on_connection(|connection| {
        run(connection, "SET kept a EX 5000", OK);
        run(connection, "SETBIT kept 6 1", ZERO);
        run(connection, "SETBIT kept 15 1", ZERO);
        run(connection, "GET kept", b"$2\r\nc\x01\r\n");
        expect_seconds_left(connection, "kept", 5000);
        run(connection, "SETBIT kept-new 6 1", ZERO);
        run(connection, "TTL kept-new", NOWHERE);
    });
}

#[test]
fn setbit_on_texts_and_numbers() {
    check(&[
        ("SET text hello", OK),
        ("SETBIT text 2 0", ONE),
        ("GET text", b"$5\r\nHello\r\n"),
        ("SET number 12", OK),
        ("GETBIT number 7", ONE),
        ("SETBIT number 6 1", ZERO),
        ("GET number", b"$2\r\n32\r\n"),
        ("INCR number", b":33\r\n"),
        ("BITCOUNT number", b":8\r\n"),
        ("BITPOS number 1", b":2\r\n"),
        ("SETBIT number 1 1", ZERO),
        ("GET number", b"$2\r\ns3\r\n"),
        ("INCR number", NOT_A_NUMBER),
    ]);
}

#[test]
fn bitcount_of_bytes() {
    let steps = [
        ("BITCOUNT count", 26),
        ("BITCOUNT count 0 0", 4),
        ("BITCOUNT count 1 1", 6),
        ("BITCOUNT count 0 -1", 26),
        ("BITCOUNT count -2 -1", 7),
        ("BITCOUNT count -100 100", 26),
        ("BITCOUNT count -100 -90", 4),
        ("BITCOUNT count 6 10", 0),
        ("BITCOUNT count 3 1", 0),
        ("BITCOUNT count -1 -2", 0),
        ("BITCOUNT count -90 -100", 0),
        ("BITCOUNT count 1 1 BYTE", 6),
        ("bitcount count -2 -1 byte", 7),
        ("BITCOUNT count 1", 22),
        ("BITCOUNT count -2", 7),
        ("BITCOUNT count 9", 0),
    ];
    check_value("count", b"foobar", &steps);
}

#[test]
fn bitcount_of_bits() {
    let steps = [
        ("BITCOUNT count-bits 5 30 BIT", 17),
        ("BITCOUNT count-bits 5 30 bit", 17),
        ("BITCOUNT count-bits 0 -1 BIT", 26),
        ("BITCOUNT count-bits 1 1 BIT", 1),
        ("BITCOUNT count-bits 3 3 BIT", 0),
        ("BITCOUNT count-bits -8 -1 BIT", 4),
        ("BITCOUNT count-bits 30 5 BIT", 0),
        ("BITCOUNT count-bits 48 60 BIT", 0),
        ("BITCOUNT count-bits -100 100 BIT", 26),
    ];
    check_value("count-bits", b"foobar", &steps);
}

#[test]
fn bitpos_in_bytes() {
    let steps = [
        ("BITPOS place 1", 8),
        ("BITPOS place 0", 0),
        ("BITPOS place 0 1", 20),
        ("BITPOS place 1 2", 16),
        ("BITPOS place 1 -1", 16),
        ("BITPOS place 1 3", -1),
        ("BITPOS place 0 3", -1),
        ("BITPOS place 0 1 1", -1),
        ("BITPOS place 0 1 -1", 20),
        ("BITPOS place 1 0 0", -1),
        ("BITPOS place 1 2 1", -1),
        ("BITPOS place 1 -100 100", 8),
        ("bitpos place 0 1 -1 byte", 20),
    ];
    check_value("place", b"\x00\xff\xf0", &steps);
}

#[test]
fn bitpos_in_bits() {
    let steps = [
        ("BITPOS place-bits 1 9 20 BIT", 9),
        ("BITPOS place-bits 1 7 15 bit", 8),
        ("BITPOS place-bits 1 0 7 BIT", -1),
        ("BITPOS place-bits 0 9 15 BIT", -1),
        ("BITPOS place-bits 0 9 -1 BIT", 20),
        ("BITPOS place-bits 0 -3 -1 BIT", 21),
        ("BITPOS place-bits 1 20 9 BIT", -1),
        ("BITPOS place-bits 1 24 30 BIT", -1),
    ];
    check_value("place-bits", b"\x00\xff\xf0", &steps);
}

#[test]
fn bitpos_in_only_ones_or_only_zeros() {
    let ones = [
        ("BITPOS ones 0", 16),
        ("BITPOS ones 0 1", 16),
        ("BITPOS ones 0 -1", 16),
        ("BITPOS ones 0 2", -1),
        ("BITPOS ones 0 0 -1", -1),
        ("BITPOS ones 0 0 5", -1),
        ("BITPOS ones 0 0 -1 BIT", -1),
        ("BITPOS ones 1 1", 8),
    ];
    check_value("ones", b"\xff\xff", &ones);
    let zeros = [("BITPOS zeros 1", -1), ("BITPOS zeros 1 0 -1", -1)];
    check_value("zeros", b"\0\0", &zeros);
}

#[test]
fn bitcount_and_bitpos_on_missing_and_empty_keys() {
    on_connection(|connection| {
        set(connection, b"empty", b"");
        for (line, missing, empty) in [
            ("BITCOUNT KEY", 0, 0),
            ("BITCOUNT KEY 0 -1", 0, 0),
            ("BITCOUNT KEY 5 1 BIT", 0, 0),
            ("BITPOS KEY 0", 0, -1),
            ("BITPOS KEY 0 5", 0, -1),
            ("BITPOS KEY 0 5 1", 0, -1),
            ("BITPOS KEY 0 0 -1 BIT", 0, -1),
            ("BITPOS KEY 1", -1, -1),
            ("BITPOS KEY 1 0 -1", -1, -1),
            ("GETBIT KEY 0", 0, 0),
        ] {
            check_numbers(connection, &[(&line.replace("KEY", "nothing"), missing)]);
            check_numbers(connection, &[(&line.replace("KEY", "empty"), empty)]);
        }
        run(connection, "GET nothing", MISSING);
    });
}

#[test]
fn long_values() {
    let every: Vec<u8> = (0..=255).collect();
    let counts = [
        ("BITCOUNT long", 4_194_304),
        ("BITCOUNT long 1 -2", 4_194_296),
        ("BITCOUNT long 3 -4 BIT", 4_194_301),
        ("BITPOS long 1 1048320", 8_386_575),
    ];
    check_value("long", &every.repeat(MEGABYTE / 256), &counts);
    let ones = [
        ("BITPOS long-ones 0", 8_388_608),
        ("BITPOS long-ones 0 0 -1", -1),
        ("SETBIT long-ones 8388600 0", 1),
        ("BITPOS long-ones 0 0 -1", 8_388_600),
        ("BITCOUNT long-ones", 8_388_607),
        ("SETBIT long-ones 8388600 1", 0),
    ];
    check_value("long-ones", &vec![0xff; MEGABYTE], &ones);
    on_connection(|connection| {
        let grown = [
            ("SETBIT long-grown 8388607 1", 0),
            ("STRLEN long-grown", 1_048_576),
            ("BITPOS long-grown 1", 8_388_607),
            ("BITCOUNT long-grown", 1),
        ];
        check_numbers(connection, &grown);
    });
}

#[test]
fn watch_sees_a_changed_bit() {
    on_connections(2, |connections| {
        for (line, reply, changes) in [
            ("SETBIT watched 7 1", ONE, false),
            ("SETBIT watched 6 0", ZERO, false),
            ("SETBIT watched 7 0", ONE, true),
            ("SETBIT watched 6 1", ZERO, true),
            ("SETBIT watched 8 0", ZERO, true),
            ("SETBIT watched-new 0 0", ZERO, true),
            ("SETBIT watched 7 2", BAD_BIT, false),
            ("GETBIT watched 7", ONE, false),
            ("BITCOUNT watched", ONE, false),
            ("BITPOS watched 1", b":7\r\n", false),
        ] {
            println!("{line}");
            for changed_by in 0..2 {
                let delete = request(&[b"DEL", b"watched", b"watched-new"]);
                connections[1].send(&delete);
                connections[1].receive_exactly(ZERO.len());
                run(&mut connections[1], "SETBIT watched 7 1", ZERO);
                run(&mut connections[0], "WATCH watched watched-new", OK);
                run(&mut connections[changed_by], line, reply);
                run(&mut connections[0], "MULTI", OK);
                run(&mut connections[0], "PING", QUEUED);
                let result: &[u8] = if changes {
                    b"*-1\r\n"
                } else {
                    b"*1\r\n+PONG\r\n"
                };
                run(&mut connections[0], "EXEC", result);
            }
        }
    });
}

#[test]
fn bits_inside_a_transaction() {
    on_connection(|connection| {
        run(connection, "MULTI", OK);
        for line in [
            "SETBIT queued 1 1",
            "SETBIT queued x 1",
            "GETBIT queued 1",
            "BITPOS queued 2",
            "BITPOS queued 1",
            "BITCOUNT queued",
        ] {
            run(connection, line, QUEUED);
        }
        let replies = [b"*6\r\n", ZERO, BAD_OFFSET, ONE, NOT_ZERO_OR_ONE, ONE, ONE];
        run(connection, "EXEC", &replies.concat());
        run(connection, "GET queued", b"$1\r\n@\r\n");
    });
}

#[test]
fn errors_of_offsets_and_bits() {
    let offsets = [
        "x",
        "",
        "-1",
        "1.5",
        "01",
        "#1",
        "4294967296",
        "99999999999999999999",
    ];
    on_connection(|connection| {
        for offset in offsets {
            println!("the offset {offset:?}");
            run(connection, &format!("SETBIT bad {offset} 1"), BAD_OFFSET);
            run(connection, &format!("GETBIT bad {offset}"), BAD_OFFSET);
        }
        for bit in ["2", "-1", "x", "", "01"] {
            println!("the bit {bit:?}");
            run(connection, &format!("SETBIT bad 0 {bit}"), BAD_BIT);
        }
        run(connection, "EXISTS bad", ZERO);
    });
}

#[test]
fn errors_of_ranges() {
    on_connection(|connection| {
        run(connection, "SET range foobar", OK);
        for key in ["range", "range-missing"] {
            for (line, error) in [
                ("BITCOUNT KEY x", NOT_A_NUMBER),
                ("BITCOUNT KEY 1 x", NOT_A_NUMBER),
                ("BITCOUNT KEY 1 BIT", NOT_A_NUMBER),
                ("BITCOUNT KEY 1 2 x", SYNTAX),
                ("BITCOUNT KEY 1 2 BIT BIT", SYNTAX),
                ("BITPOS KEY x", NOT_A_NUMBER),
                ("BITPOS KEY 2", NOT_ZERO_OR_ONE),
                ("BITPOS KEY -1", NOT_ZERO_OR_ONE),
                ("BITPOS KEY 1 x", NOT_A_NUMBER),
                ("BITPOS KEY 1 1 x", NOT_A_NUMBER),
                ("BITPOS KEY 1 0 BIT", NOT_A_NUMBER),
                ("BITPOS KEY 1 1 2 x", SYNTAX),
                ("BITPOS KEY 1 1 2 BIT BIT", SYNTAX),
            ] {
                println!("{line} with {key}");
                run(connection, &line.replace("KEY", key), error);
            }
        }
    });
}

#[test]
fn wrong_type_and_which_error_comes_first() {
    check(&[
        ("RPUSH list a", ONE),
        ("SETBIT list 0 1", WRONG_TYPE),
        ("GETBIT list 0", WRONG_TYPE),
        ("BITCOUNT list", WRONG_TYPE),
        ("BITCOUNT list 3 1", WRONG_TYPE),
        ("BITPOS list 1", WRONG_TYPE),
        ("SETBIT list x 1", BAD_OFFSET),
        ("SETBIT list 0 2", BAD_BIT),
        ("SETBIT list x 2", BAD_OFFSET),
        ("GETBIT list x", BAD_OFFSET),
        ("BITCOUNT list x 1", NOT_A_NUMBER),
        ("BITCOUNT list 1 2 x", SYNTAX),
        ("BITCOUNT list x 2 y", NOT_A_NUMBER),
        ("BITCOUNT list x 2 BIT BIT", SYNTAX),
        ("BITPOS list 2", NOT_ZERO_OR_ONE),
        ("BITPOS list 2 x", NOT_ZERO_OR_ONE),
        ("BITPOS list 1 x", NOT_A_NUMBER),
        ("BITPOS list 1 x 2 y", NOT_A_NUMBER),
        ("BITPOS list 2 1 2 BIT BIT", NOT_ZERO_OR_ONE),
        ("BITPOS list 1 x 2 BIT BIT", SYNTAX),
        ("LLEN list", ONE),
    ]);
}

#[test]
fn wrong_number_of_words() {
    on_connection(|connection| {
        for line in [
            "SETBIT",
            "SETBIT words 1",
            "SETBIT words 1 1 1",
            "GETBIT words",
            "GETBIT words 1 1",
            "BITCOUNT",
            "BITPOS",
            "BITPOS words",
        ] {
            let name = line.split(' ').next().unwrap().to_lowercase();
            let error = format!("-ERR wrong number of arguments for '{name}' command\r\n");
            run(connection, line, error.as_bytes());
        }
    });
}

#[test]
fn command_info_of_bits() {
    for (name, words) in [
        ("setbit", ":4"),
        ("getbit", ":3"),
        ("bitcount", ":-2"),
        ("bitpos", ":-3"),
    ] {
        then_disconnect(|connection| {
            exchange(
                connection,
                &request(&[b"COMMAND", b"INFO", name.as_bytes()]),
                b"*1\r\n",
            );
            assert!(read_line(connection).starts_with('*'), "{name} is unknown");
            connection.expect_reply(&bulk(name.as_bytes()));
            assert_eq!(read_line(connection), words, "words of {name}");
            let flags = read_line(connection)[1..].parse().unwrap();
            for _ in 0..flags {
                read_line(connection);
            }
            let keys = [(); 3].map(|()| read_line(connection));
            assert_eq!(keys, [":1", ":1", ":1"], "key positions of {name}");
        });
    }
}
