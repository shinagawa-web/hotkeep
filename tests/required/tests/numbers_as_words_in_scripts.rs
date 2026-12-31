use support::{bulk, exchange, on_connection, request};

fn expect_words(numbers: &[(&str, &str)]) {
    on_connection(|connection| {
        for (number, word) in numbers {
            println!("{number}");
            let script = format!("return redis.call('ECHO', {number})");
            let eval = request(&[b"EVAL", script.as_bytes(), b"0"]);
            exchange(connection, &eval, &bulk(word.as_bytes()));
        }
    });
}

#[test]
fn parts_have_the_fewest_digits() {
    expect_words(&[
        ("0.1", "0.1"),
        ("-4.35", "-4.35"),
        ("1/3", "0.3333333333333333"),
        ("1.5", "1.5"),
        ("0.00001", "0.00001"),
        ("0.00001234", "1.234e-5"),
        ("1e-7", "1e-7"),
        ("1e300", "1e+300"),
    ]);
}

#[test]
fn large_whole_numbers_have_no_exponent() {
    expect_words(&[
        ("2^53", "9007199254740992"),
        ("1e18", "1000000000000000000"),
        ("2^62", "4611686018427387904"),
        ("2^63", "9223372036854776000"),
        ("-2^63", "-9223372036854776000"),
        ("1e19", "1e+19"),
    ]);
}

#[test]
fn zero_has_no_sign() {
    expect_words(&[
        ("tonumber('-0')", "0"),
        ("0", "0"),
        ("1/0", "inf"),
        ("-1/0", "-inf"),
    ]);
    on_connection(|connection| {
        let script = b"local n = 0/0 local a, b = redis.call('ECHO', n), redis.call('ECHO', -n) \
            return a < b and a .. b or b .. a";
        let eval = request(&[b"EVAL", script, b"0"]);
        exchange(connection, &eval, &bulk(b"-nannan"));
    });
}
