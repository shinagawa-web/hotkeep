use support::{exchange, on_connection, request};

const LEAST: &str = "-9223372036854775808";

fn check(value: &str, number: &str) {
    println!("{value}");
    let script = format!("return {{{value}, {{{value}}}}}");
    let reply = format!("*2\r\n:{number}\r\n*1\r\n:{number}\r\n");
    on_connection(|connection| {
        let eval = request(&[b"EVAL", script.as_bytes(), b"0"]);
        exchange(connection, &eval, reply.as_bytes());
    });
}

#[test]
fn only_numbers_with_room_are_kept() {
    for value in [
        "2^63",
        "9223372036854775807",
        "2^63 + 2048",
        "2^64",
        "1e300",
        "1 / 0",
        "-2^63",
        "-2^63 - 2048",
        "-1 / 0",
        "0 / 0",
        "-(0 / 0)",
    ] {
        check(value, LEAST);
    }
    check("2^63 - 1024", "9223372036854774784");
    check("-2^63 + 1024", "-9223372036854774784");
    check("2^53 + 1", "9007199254740992");
    check("3.99", "3");
    check("-3.99", "-3");
    check("-0.5", "0");
}

#[test]
fn counts_of_hashes_are_numbers() {
    let key = b"large number from a script";
    on_connection(|connection| {
        let script = b"return redis.call('HINCRBY', KEYS[1], 'field', ARGV[1])";
        let eval = request(&[b"EVAL", script, b"1", key, b"9223372036854775807"]);
        exchange(connection, &eval, format!(":{LEAST}\r\n").as_bytes());
        let get = request(&[b"HGET", key, b"field"]);
        exchange(connection, &get, b"$19\r\n9223372036854775807\r\n");
    });
}
