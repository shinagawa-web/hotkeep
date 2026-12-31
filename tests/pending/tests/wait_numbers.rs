use support::{exchange, on_connection, request};

const NOT_A_NUMBER: &str = "-ERR value is not an integer or out of range\r\n";
const BAD_COUNT: &str = "-ERR value is out of range, value must between 0 and 2147483647\r\n";
const BAD_LOCAL: &str = "-ERR value is out of range, value must between 0 and 1\r\n";
const NO_TIME: &str = "-ERR timeout is not an integer or out of range\r\n";
const NEGATIVE: &str = "-ERR timeout is negative\r\n";
const TOO_LONG: &str = "-ERR timeout is out of range\r\n";
const LONGEST: &str = "9223372036854775807";

fn check(words: &[&str], reply: &str) {
    println!("{words:?}");
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    on_connection(|connection| exchange(connection, &request(&words), reply.as_bytes()));
}

#[test]
fn wait_takes_a_count_of_31_bits() {
    for count in ["-1", "2147483648", "-2147483649", LONGEST] {
        check(&["WAIT", count, "0"], BAD_COUNT);
        check(&["WAIT", count, "a"], BAD_COUNT);
    }
    for count in ["a", "", "+1", "01", "9223372036854775808"] {
        check(&["WAIT", count, "-1"], NOT_A_NUMBER);
    }
    check(&["WAIT", "2147483647", "1"], ":0\r\n");
}

#[test]
fn wait_refuses_times_past_the_end_of_time() {
    check(&["WAIT", "0", LONGEST], TOO_LONG);
    check(&["WAIT", "1", LONGEST], TOO_LONG);
    check(&["WAIT", "0", "9000000000000000000"], ":0\r\n");
    check(&["WAIT", "0", "9223372036854775808"], NO_TIME);
    check(&["WAIT", "0", "-1"], NEGATIVE);
}

#[test]
fn waitaof_reads_its_numbers_like_wait() {
    check(&["WAITAOF", "a", "b", "c"], NOT_A_NUMBER);
    check(&["WAITAOF", "9223372036854775808", "0", "0"], NOT_A_NUMBER);
    check(&["WAITAOF", "2", "b", "c"], BAD_LOCAL);
    check(&["WAITAOF", "-1", "b", "c"], BAD_LOCAL);
    check(&["WAITAOF", "0", "b", "c"], NOT_A_NUMBER);
    check(&["WAITAOF", "0", "-1", "c"], BAD_COUNT);
    check(&["WAITAOF", "1", "2147483648", "0"], BAD_COUNT);
    check(&["WAITAOF", "1", "0", LONGEST], TOO_LONG);
    check(&["WAITAOF", "0", "0", "0"], "*2\r\n:0\r\n:0\r\n");
}
