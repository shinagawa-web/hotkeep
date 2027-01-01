use support::{array, on_connection, run};

const START: &str = "COMMAND GETKEYS MIGRATE 127.0.0.1 1";
const WRONG_WORDS: &[u8] = b"-ERR Invalid arguments specified for command\r\n";

fn check_keys(cases: &[(&str, &[&str])]) {
    on_connection(|connection| {
        for (words, keys) in cases {
            println!("{words}");
            run(connection, &format!("{START} {words}"), &array(keys));
        }
    });
}

#[test]
fn other_words_are_not_checked() {
    check_keys(&[
        ("a 0 5 COPY FOO", &["a"]),
        ("a x 5", &["a"]),
        ("a 0 x AUTH", &["a"]),
        (" 0 5 FOO KEYS a b", &["a", "b"]),
        (" x 5 KEYS a b", &["a", "b"]),
        (" 0 5 foo keys a b", &["a", "b"]),
    ]);
}

#[test]
fn a_password_is_not_the_word_keys() {
    check_keys(&[
        (" 0 5 AUTH KEYS a b", &[""]),
        (" 0 5 auth keys a b", &[""]),
        (" 0 5 AUTH2 u KEYS a", &[""]),
        (" 0 5 FOO AUTH KEYS a", &[""]),
        ("a 0 5 AUTH2 KEYS b", &["a"]),
        (" 0 5 AUTH KEYS KEYS a", &["a"]),
        (" 0 5 AUTH2 KEYS KEYS KEYS a", &["a"]),
        (" 0 5 AUTH AUTH2 KEYS a", &["a"]),
    ]);
}

#[test]
fn the_first_word_keys_is_used() {
    check_keys(&[
        (" 0 5 KEYS a KEYS b", &["a", "KEYS", "b"]),
        (" 0 5 KEYS KEYS a", &["KEYS", "a"]),
        (" KEYS 5 a", &[""]),
        (" 0 KEYS a", &[""]),
    ]);
}

#[test]
fn nothing_after_the_word_keys() {
    check_keys(&[(" 0 5 KEYS", &[""]), (" 0 5 FOO KEYS", &[""])]);
}

#[test]
fn a_key_before_the_word_keys() {
    check_keys(&[("a 0 5 KEYS", &["a"]), ("a 0 5 FOO keys", &["a"])]);
    on_connection(|connection| {
        for words in ["a 0 5 KEYS b", "a 0 5 KEYS a", "a 0 5 FOO KEYS b"] {
            println!("{words}");
            run(connection, &format!("{START} {words}"), WRONG_WORDS);
        }
    });
}

#[test]
fn the_last_word_keys_after_another_one() {
    on_connection(|connection| {
        for words in [
            " 0 5 AUTH KEYS KEYS",
            " 0 5 AUTH2 keys p keys",
            " KEYS 5 KEYS",
            "a 0 KEYS KEYS",
            "KEYS 0 5 KEYS",
        ] {
            println!("{words}");
            run(connection, &format!("{START} {words}"), WRONG_WORDS);
        }
    });
}
