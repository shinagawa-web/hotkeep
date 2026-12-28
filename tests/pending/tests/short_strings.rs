use support::{Connection, OK, bulk, on_connection, run, set};

const LONG: usize = 1000;

fn encoding(connection: &mut Connection, key: &str, name: &str) {
    println!("{key} {name}");
    let line = format!("OBJECT ENCODING {key}");
    run(connection, &line, &bulk(name.as_bytes()));
}

#[test]
fn short_values_are_embstr() {
    on_connection(|connection| {
        for value in ["", "a", "hello", "1.5", "007", "+1", "-0", "1e3"] {
            run(connection, &format!("SET short {value}"), OK);
            encoding(connection, "short", "embstr");
        }
        set(connection, b"short", &[b'x'; 32]);
        encoding(connection, "short", "embstr");
        run(connection, "EXPIRE short 1000", b":1\r\n");
        encoding(connection, "short", "embstr");
    });
}

#[test]
fn long_values_are_raw() {
    on_connection(|connection| {
        for length in [200, LONG, 100_000] {
            set(connection, b"long", &vec![b'x'; length]);
            encoding(connection, "long", "raw");
        }
        run(connection, "EXPIRE long 1000", b":1\r\n");
        encoding(connection, "long", "raw");
        run(connection, "SET long hello", OK);
        encoding(connection, "long", "embstr");
    });
}

#[test]
fn numbers_of_64_bits_are_int() {
    on_connection(|connection| {
        for (value, name) in [
            ("0", "int"),
            ("-1", "int"),
            ("123456789", "int"),
            ("9223372036854775807", "int"),
            ("-9223372036854775808", "int"),
            ("9223372036854775808", "embstr"),
            ("-9223372036854775809", "embstr"),
        ] {
            run(connection, &format!("SET number {value}"), OK);
            encoding(connection, "number", name);
        }
    });
}

#[test]
fn append_makes_raw() {
    on_connection(|connection| {
        run(connection, "SET append hello", OK);
        run(connection, "APPEND append !", b":6\r\n");
        encoding(connection, "append", "raw");
        run(connection, "SET append 12", OK);
        encoding(connection, "append", "int");
        run(connection, "APPEND append 3", b":3\r\n");
        encoding(connection, "append", "raw");
        run(connection, "INCR append", b":124\r\n");
        encoding(connection, "append", "int");
    });
}

#[test]
fn append_to_a_missing_key_is_like_set() {
    on_connection(|connection| {
        run(connection, "APPEND append-text hello", b":5\r\n");
        encoding(connection, "append-text", "embstr");
        run(connection, "APPEND append-number 12", b":2\r\n");
        encoding(connection, "append-number", "int");
    });
}

#[test]
fn setrange_makes_raw() {
    on_connection(|connection| {
        run(connection, "SETRANGE setrange 0 hello", b":5\r\n");
        encoding(connection, "setrange", "raw");
        for (value, name) in [("hello", "embstr"), ("12345", "int")] {
            run(connection, &format!("SET setrange {value}"), OK);
            run(connection, "SETRANGE setrange 1 ", b":5\r\n");
            encoding(connection, "setrange", name);
            run(connection, "SETRANGE setrange 1 9", b":5\r\n");
            encoding(connection, "setrange", "raw");
        }
    });
}

#[test]
fn incrbyfloat_makes_embstr() {
    on_connection(|connection| {
        run(connection, "SET float 5", OK);
        encoding(connection, "float", "int");
        for (step, sum) in [("0.5", "5.5"), ("0.5", "6"), ("1", "7")] {
            let line = format!("INCRBYFLOAT float {step}");
            run(connection, &line, &bulk(sum.as_bytes()));
            encoding(connection, "float", "embstr");
        }
        run(connection, "INCR float", b":8\r\n");
        encoding(connection, "float", "int");
    });
}

#[test]
fn getex_changes_nothing() {
    let long = "x".repeat(LONG);
    on_connection(|connection| {
        for (value, name) in [("hello", "embstr"), ("12", "int"), (&long, "raw")] {
            run(connection, &format!("SET getex {value}"), OK);
            for option in ["", " EX 1000", " PERSIST"] {
                let line = format!("GETEX getex{option}");
                run(connection, &line, &bulk(value.as_bytes()));
                encoding(connection, "getex", name);
            }
        }
    });
}
