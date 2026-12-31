use support::{exchange, on_connection, request};

const EMPTY: &str = "*2\r\n$1\r\n0\r\n*0\r\n";
const BAD_CURSOR: &str = "-ERR invalid cursor\r\n";

fn check(words: &[&str], reply: &str) {
    println!("{words:?}");
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    on_connection(|connection| exchange(connection, &request(&words), reply.as_bytes()));
}

#[test]
fn cursors_below_64_bits_with_a_sign_are_read_like_positive_ones() {
    for name in ["SSCAN", "HSCAN", "ZSCAN"] {
        for cursor in ["-9223372036854775809", "-18446744073709551615"] {
            check(&[name, "missing", cursor], EMPTY);
        }
        for cursor in [
            "-1",
            "-9223372036854775808",
            "-18446744073709551616",
            "18446744073709551616",
        ] {
            check(&[name, "missing", cursor], BAD_CURSOR);
        }
    }
}
