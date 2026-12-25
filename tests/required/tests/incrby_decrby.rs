use support::{OK, exchange, on_connection, request};

const NOT_A_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const OVERFLOW: &[u8] = b"-ERR increment or decrement would overflow\r\n";
const DECREMENT_OVERFLOW: &[u8] = b"-ERR decrement would overflow\r\n";
const INCRBY_COUNT: &[u8] = b"-ERR wrong number of arguments for 'incrby' command\r\n";
const DECRBY_COUNT: &[u8] = b"-ERR wrong number of arguments for 'decrby' command\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";

fn check(steps: &[(&str, &[u8])]) {
    on_connection(|connection| {
        for (command, reply) in steps {
            let words: Vec<_> = command.split(' ').map(str::as_bytes).collect();
            exchange(connection, &request(&words), reply);
        }
    });
}

#[test]
fn missing_keys_start_at_zero() {
    check(&[
        ("INCRBY by-missing-up 5", b":5\r\n"),
        ("GET by-missing-up", b"$1\r\n5\r\n"),
        ("DECRBY by-missing-down 5", b":-5\r\n"),
        ("GET by-missing-down", b"$2\r\n-5\r\n"),
        ("INCRBY by-missing-zero 0", b":0\r\n"),
        ("GET by-missing-zero", b"$1\r\n0\r\n"),
    ]);
}

#[test]
fn steps_of_both_signs() {
    check(&[
        ("SET by-signs 10", OK),
        ("INCRBY by-signs 32", b":42\r\n"),
        ("INCRBY by-signs -50", b":-8\r\n"),
        ("DECRBY by-signs -108", b":100\r\n"),
        ("DECRBY by-signs 1", b":99\r\n"),
        ("decrby by-signs 0", b":99\r\n"),
        ("incrby by-signs 5000000000", b":5000000099\r\n"),
        ("GET by-signs", b"$10\r\n5000000099\r\n"),
    ]);
}

#[test]
fn steps_that_are_no_numbers() {
    let steps = [
        "x",
        "",
        "+1",
        "01",
        "-0",
        "1.0",
        "1e3",
        "9223372036854775808",
        "-9223372036854775809",
    ];
    for step in steps {
        check(&[
            ("SET by-refused 7", OK),
            (&format!("INCRBY by-refused {step}"), NOT_A_NUMBER),
            (&format!("DECRBY by-refused {step}"), NOT_A_NUMBER),
            ("GET by-refused", b"$1\r\n7\r\n"),
        ]);
    }
}

#[test]
fn values_that_are_no_numbers() {
    check(&[
        ("SET by-text text", OK),
        ("INCRBY by-text 2", NOT_A_NUMBER),
        ("DECRBY by-text 2", NOT_A_NUMBER),
        ("GET by-text", b"$4\r\ntext\r\n"),
    ]);
}

#[test]
fn limits_of_64_bits() {
    check(&[
        (
            "INCRBY by-limit 9223372036854775807",
            b":9223372036854775807\r\n",
        ),
        ("INCRBY by-limit 1", OVERFLOW),
        ("DECRBY by-limit -1", OVERFLOW),
        ("DECRBY by-limit 9223372036854775807", b":0\r\n"),
        (
            "INCRBY by-limit -9223372036854775808",
            b":-9223372036854775808\r\n",
        ),
        ("INCRBY by-limit -1", OVERFLOW),
        ("DECRBY by-limit 1", OVERFLOW),
        ("GET by-limit", b"$20\r\n-9223372036854775808\r\n"),
    ]);
}

#[test]
fn a_step_that_cannot_be_negated() {
    check(&[
        ("SET by-lowest -1", OK),
        ("DECRBY by-lowest -9223372036854775808", DECREMENT_OVERFLOW),
        ("GET by-lowest", b"$2\r\n-1\r\n"),
        ("SET by-lowest text", OK),
        ("DECRBY by-lowest -9223372036854775808", DECREMENT_OVERFLOW),
    ]);
}

#[test]
fn expiry_stays() {
    check(&[
        ("SET by-expiry 1 PX 1000400", OK),
        ("INCRBY by-expiry 10", b":11\r\n"),
        ("DECRBY by-expiry 5", b":6\r\n"),
        ("TTL by-expiry", b":1000\r\n"),
    ]);
}

#[test]
fn wrong_number_of_arguments() {
    check(&[
        ("INCRBY", INCRBY_COUNT),
        ("INCRBY by-count", INCRBY_COUNT),
        ("INCRBY by-count 1 2", INCRBY_COUNT),
        ("DECRBY", DECRBY_COUNT),
        ("DECRBY by-count", DECRBY_COUNT),
        ("DECRBY by-count 1 2", DECRBY_COUNT),
    ]);
}

#[test]
fn inside_a_transaction() {
    check(&[
        ("MULTI", OK),
        ("INCRBY by-inside 5", QUEUED),
        ("DECRBY by-inside 2", QUEUED),
        ("INCRBY by-inside x", QUEUED),
        (
            "EXEC",
            b"*3\r\n:5\r\n:3\r\n-ERR value is not an integer or out of range\r\n",
        ),
        ("MULTI", OK),
        ("INCRBY by-inside", INCRBY_COUNT),
        ("EXEC", ABORTED),
        ("GET by-inside", b"$1\r\n3\r\n"),
    ]);
}
