use support::{MISSING, OK, array, bulk, check, on_connection, run};

const INFINITE_STEP: &[u8] = b"-ERR BYFLOAT increment cannot be Infinity\r\n";
const INFINITE_VALUE: &[u8] = b"-ERR value cannot be Infinity\r\n";
const INFINITE_SUM: &[u8] = b"-ERR increment would produce NaN or Infinity\r\n";
const NO_STEP: &[u8] = b"-ERR Increment is not a valid float\r\n";
const NO_VALUE: &[u8] = b"-ERR value is not a valid float\r\n";
const NO_UPPER: &[u8] = b"-ERR UBOUND is not a valid float\r\n";
const NO_LOWER: &[u8] = b"-ERR LBOUND is not a valid float\r\n";
const BOUNDS: &[u8] = b"-ERR LBOUND can't be greater than UBOUND\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";

fn check_limits(key: &str, limits: &[(&str, &str, &str, &str)]) {
    on_connection(|connection| {
        for (start, options, value, change) in limits {
            println!("{start} and {options}");
            run(connection, &format!("SET {key} {start}"), OK);
            let line = format!("INCREX {key} BYFLOAT {options} SATURATE");
            run(connection, &line, &array(&[value, change]));
            run(connection, &format!("GET {key}"), &bulk(value.as_bytes()));
        }
    });
}

#[test]
fn an_infinite_step_comes_before_the_limits() {
    check(&[
        ("INCREX order UBOUND x BYFLOAT inf", INFINITE_STEP),
        ("INCREX order BYFLOAT inf UBOUND x", INFINITE_STEP),
        ("INCREX order LBOUND x BYFLOAT -inf", INFINITE_STEP),
        ("INCREX order UBOUND 1 LBOUND 2 BYFLOAT inf", INFINITE_STEP),
        ("INCREX order EX 0 UBOUND x BYFLOAT inf", INFINITE_STEP),
        ("GET order", MISSING),
    ]);
}

#[test]
fn an_infinite_step_comes_before_the_type() {
    check(&[
        ("RPUSH type a", b":1\r\n"),
        ("INCREX type UBOUND x BYFLOAT inf", INFINITE_STEP),
        ("INCREX type BYFLOAT inf", INFINITE_STEP),
        ("INCREX type BYFLOAT 1", WRONG_TYPE),
    ]);
}

#[test]
fn other_errors_keep_their_order() {
    check(&[
        ("INCREX other UBOUND x BYFLOAT inf NOPE", SYNTAX),
        ("INCREX other UBOUND x BYFLOAT x", NO_STEP),
        ("INCREX other UBOUND x LBOUND y BYFLOAT 1", NO_LOWER),
        ("INCREX other UBOUND x BYFLOAT 1", NO_UPPER),
        ("INCREX other UBOUND 1 LBOUND 2 BYFLOAT 1", BOUNDS),
        ("GET other", MISSING),
    ]);
}

#[test]
fn a_large_upper_limit_is_exact() {
    let smallest = "-9223372036854775808";
    let option = format!("1 UBOUND {smallest}");
    check_limits(
        "upper",
        &[
            ("0", &option, smallest, smallest),
            ("5", &option, smallest, "-9223372036854775813"),
            (
                "0",
                "1 UBOUND -9223372036854775807",
                "-9223372036854775807",
                "-9223372036854775807",
            ),
            (
                "0",
                "1 UBOUND -9007199254740993",
                "-9007199254740993",
                "-9007199254740993",
            ),
            ("0", "1 UBOUND -1.5", "-1.5", "-1.5"),
        ],
    );
}

#[test]
fn a_large_lower_limit_is_exact() {
    let largest = "9223372036854775807";
    let next = "9223372036854775808";
    let odd = "9007199254740993";
    check_limits(
        "lower",
        &[
            ("0", &format!("-1 LBOUND {largest}"), largest, largest),
            ("0", &format!("-1 LBOUND {next}"), next, next),
            ("0", &format!("-1 LBOUND {odd}"), odd, odd),
        ],
    );
}

#[test]
fn a_missing_key_gets_the_exact_limit() {
    let smallest = "-9223372036854775808";
    let line = format!("INCREX new BYFLOAT 1 UBOUND {smallest}");
    check(&[
        (&line, &array(&["0", "0"])),
        ("GET new", MISSING),
        (&format!("{line} SATURATE"), &array(&[smallest, smallest])),
        ("GET new", &bulk(smallest.as_bytes())),
    ]);
}

#[test]
fn an_infinite_value() {
    on_connection(|connection| {
        for value in ["inf", "-inf", "Infinity"] {
            println!("{value}");
            run(connection, &format!("SET infinite {value}"), OK);
            for options in ["1", "-1", "1 SATURATE", "1 UBOUND 5", "1 UBOUND 5 SATURATE"] {
                let line = format!("INCREX infinite BYFLOAT {options}");
                run(connection, &line, INFINITE_VALUE);
            }
            run(connection, "INCREX infinite BYFLOAT inf", INFINITE_STEP);
            run(connection, "INCRBYFLOAT infinite 1", INFINITE_SUM);
            run(connection, "GET infinite", &bulk(value.as_bytes()));
        }
    });
}

#[test]
fn a_value_that_is_no_number() {
    check(&[
        ("SET text nan", OK),
        ("INCREX text BYFLOAT 1", NO_VALUE),
        ("SET text x", OK),
        ("INCREX text BYFLOAT 1", NO_VALUE),
        ("GET text", &bulk(b"x")),
    ]);
}
