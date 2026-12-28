use support::{OK, array, bulk, on_connection, run};

const LARGEST: &str = "9223372036854775807";
const SMALLEST: &str = "-9223372036854775808";
const NO_FLOAT: &[u8] = b"-ERR value is not a valid float\r\n";
const NO_STEP: &[u8] = b"-ERR Increment is not a valid float\r\n";

fn check_sums(key: &str, sums: &[(&str, &str, &str, &str)]) {
    on_connection(|connection| {
        let mut added: &[u8] = b":1\r\n";
        for (start, step, sum, change) in sums {
            println!("{start} and {step}");
            let sum = bulk(sum.as_bytes());
            run(connection, &format!("SET {key} {start}"), OK);
            run(connection, &format!("INCRBYFLOAT {key} {step}"), &sum);
            run(connection, &format!("GET {key}"), &sum);
            run(connection, &format!("HSET {key}-hash f {start}"), added);
            added = b":0\r\n";
            let line = format!("HINCRBYFLOAT {key}-hash f {step}");
            run(connection, &line, &sum);
            run(connection, &format!("HGET {key}-hash f"), &sum);
            run(connection, &format!("SET {key} {start}"), OK);
            let pair = [b"*2\r\n", &sum[..], &bulk(change.as_bytes())].concat();
            run(connection, &format!("INCREX {key} BYFLOAT {step}"), &pair);
            run(connection, &format!("GET {key}"), &sum);
        }
    });
}

#[test]
fn large_sums_are_exact() {
    check_sums(
        "large",
        &[
            (LARGEST, "0x10", "9223372036854775823", "16"),
            (LARGEST, "0x1", "9223372036854775808", "1"),
            (LARGEST, "0X1F", "9223372036854775838", "31"),
            (LARGEST, "0x1p4", "9223372036854775823", "16"),
            ("9007199254740992", "0x1", "9007199254740993", "1"),
        ],
    );
}

#[test]
fn large_sums_with_a_sign_are_exact() {
    check_sums(
        "sign",
        &[
            (LARGEST, "+0x10", "9223372036854775823", "16"),
            (LARGEST, "-0x10", "9223372036854775791", "-16"),
            (SMALLEST, "-0x10", "-9223372036854775824", "-16"),
            (SMALLEST, "0x10", "-9223372036854775792", "16"),
        ],
    );
}

#[test]
fn large_sums_with_a_point_are_exact() {
    check_sums(
        "point",
        &[
            ("9007199254740993", "0x0.8", "9007199254740993.5", "0.5"),
            ("9007199254740993", "-0x1.8", "9007199254740991.5", "-1.5"),
            ("9007199254740993", "0x10.0", "9007199254741009", "16"),
        ],
    );
}

#[test]
fn a_large_step_is_exact() {
    check_sums(
        "step",
        &[
            ("1", "0x7ffffffffffffffe", LARGEST, "9223372036854775806"),
            (
                "0",
                "-0x20000000000001",
                "-9007199254740993",
                "-9007199254740993",
            ),
        ],
    );
}

#[test]
fn small_sums() {
    check_sums(
        "small",
        &[
            ("1", "0x10", "17", "16"),
            ("17", "-0x1.8", "15.5", "-1.5"),
            ("15.5", "+0x.8", "16", "0.5"),
            ("16", "0xA.", "26", "10"),
            ("26", "0x1P-2", "26.25", "0.25"),
            ("0x10", "0x1", "17", "1"),
        ],
    );
}

#[test]
fn incomplete_steps() {
    on_connection(|connection| {
        run(connection, "SET incomplete 1", OK);
        run(connection, "HSET incomplete-hash f 1", b":1\r\n");
        for step in ["0x", "0x1p", "0x1g"] {
            run(
                connection,
                &format!("INCRBYFLOAT incomplete {step}"),
                NO_FLOAT,
            );
            let line = format!("HINCRBYFLOAT incomplete-hash f {step}");
            run(connection, &line, NO_FLOAT);
            let line = format!("INCREX incomplete BYFLOAT {step}");
            run(connection, &line, NO_STEP);
        }
        run(connection, "MGET incomplete", &array(&["1"]));
    });
}
