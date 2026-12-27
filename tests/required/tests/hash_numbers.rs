use support::{check, hgetall, on_connection, run};

const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const BAD_VALUE: &[u8] = b"-ERR hash value is not an integer\r\n";
const OVERFLOW: &[u8] = b"-ERR increment or decrement would overflow\r\n";
const NO_NUMBERS: [&str; 10] = [
    "x",
    "",
    "+1",
    "01",
    "-0",
    "1.0",
    "1e3",
    "0x1",
    "9223372036854775808",
    "-9223372036854775809",
];

#[test]
fn missing_fields_start_at_zero() {
    check(&[
        ("HINCRBY add-missing a 5", b":5\r\n"),
        ("HINCRBY add-missing b -5", b":-5\r\n"),
        ("HINCRBY add-missing c 0", b":0\r\n"),
        (
            "HMGET add-missing a b c",
            b"*3\r\n$1\r\n5\r\n$2\r\n-5\r\n$1\r\n0\r\n",
        ),
        ("HLEN add-missing", b":3\r\n"),
    ]);
}

#[test]
fn steps_of_both_signs() {
    check(&[
        ("HSET add-signs a 10 b 1", b":2\r\n"),
        ("HINCRBY add-signs a 32", b":42\r\n"),
        ("HINCRBY add-signs a -50", b":-8\r\n"),
        ("HINCRBY add-signs a 0", b":-8\r\n"),
        ("HINCRBY add-signs a 5000000000", b":4999999992\r\n"),
        (
            "HMGET add-signs a b",
            b"*2\r\n$10\r\n4999999992\r\n$1\r\n1\r\n",
        ),
    ]);
}

#[test]
fn limits_of_64_bits() {
    check(&[
        (
            "HINCRBY add-limit a 9223372036854775807",
            b":9223372036854775807\r\n",
        ),
        ("HINCRBY add-limit a 1", OVERFLOW),
        ("HGET add-limit a", b"$19\r\n9223372036854775807\r\n"),
        ("HINCRBY add-limit a -9223372036854775807", b":0\r\n"),
        (
            "HINCRBY add-limit a -9223372036854775808",
            b":-9223372036854775808\r\n",
        ),
        ("HINCRBY add-limit a -1", OVERFLOW),
        ("HINCRBY add-limit a -9223372036854775808", OVERFLOW),
        ("HGET add-limit a", b"$20\r\n-9223372036854775808\r\n"),
        ("HINCRBY add-limit a 9223372036854775807", b":-1\r\n"),
    ]);
}

#[test]
fn steps_that_are_no_numbers() {
    on_connection(|connection| {
        run(connection, "HSET add-refused a 7", b":1\r\n");
        for step in NO_NUMBERS {
            for field in ["add-refused a", "add-refused b", "add-refused-key a"] {
                run(connection, &format!("HINCRBY {field} {step}"), NOT_A_NUMBER);
            }
        }
        hgetall(connection, b"add-refused", &[("a", "7")]);
        run(connection, "EXISTS add-refused-key", b":0\r\n");
    });
}

#[test]
fn values_that_are_no_numbers() {
    on_connection(|connection| {
        for value in NO_NUMBERS {
            run(connection, &format!("HSET add-text a {value}"), b":1\r\n");
            run(connection, "HINCRBY add-text a 1", BAD_VALUE);
            run(connection, "HINCRBY add-text a x", NOT_A_NUMBER);
            hgetall(connection, b"add-text", &[("a", value)]);
            run(connection, "HDEL add-text a", b":1\r\n");
        }
    });
}
