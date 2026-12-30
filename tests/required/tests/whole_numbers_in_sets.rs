use support::{on_connection, run};

const NUMBERS: [&str; 9] = [
    "0",
    "-1",
    "32767",
    "-32769",
    "2147483647",
    "2147483648",
    "-2147483649",
    "9223372036854775807",
    "-9223372036854775808",
];

#[test]
fn numbers_of_every_size_are_found_and_removed() {
    on_connection(|connection| {
        for number in NUMBERS {
            run(connection, &format!("SADD sizes {number}"), b":1\r\n");
            run(connection, &format!("SADD sizes {number}"), b":0\r\n");
        }
        for number in NUMBERS {
            run(connection, &format!("SISMEMBER sizes {number}"), b":1\r\n");
        }
        run(connection, "SISMEMBER sizes 9223372036854775806", b":0\r\n");
        run(connection, "SISMEMBER sizes 9223372036854775808", b":0\r\n");
        for number in NUMBERS {
            run(connection, &format!("SREM sizes {number}"), b":1\r\n");
        }
        run(connection, "EXISTS sizes", b":0\r\n");
    });
}

#[test]
fn numbers_stay_when_other_members_come() {
    on_connection(|connection| {
        run(connection, "SADD mixed 7 -70000 5000000000", b":3\r\n");
        run(connection, "SADD mixed 007 -0 +7 word", b":4\r\n");
        for member in ["7", "-70000", "5000000000", "007", "-0", "+7", "word"] {
            run(connection, &format!("SISMEMBER mixed {member}"), b":1\r\n");
        }
        run(connection, "SISMEMBER mixed 0", b":0\r\n");
        run(connection, "SCARD mixed", b":7\r\n");
    });
}

#[test]
fn many_numbers_stay_when_more_come() {
    on_connection(|connection| {
        for number in 0..600 {
            run(connection, &format!("SADD many {number}"), b":1\r\n");
        }
        for number in 0..600 {
            run(connection, &format!("SISMEMBER many {number}"), b":1\r\n");
        }
        run(connection, "SCARD many", b":600\r\n");
    });
}

#[test]
fn large_numbers_are_found_and_removed() {
    on_connection(|connection| {
        for number in 0..40_i64 {
            let number = 5_000_000_000 + number * 7;
            run(connection, &format!("SADD large {number}"), b":1\r\n");
        }
        run(connection, "SISMEMBER large 5000000273", b":1\r\n");
        run(connection, "SISMEMBER large 5000000274", b":0\r\n");
        run(connection, "SREM large 5000000000 5000000274", b":1\r\n");
        run(connection, "SCARD large", b":39\r\n");
    });
}
