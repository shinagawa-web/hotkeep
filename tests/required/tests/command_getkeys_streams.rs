use support::{array, on_connection, run};

const WRONG_COUNT: &[u8] = b"-ERR Invalid arguments specified for command\r\n";

fn check_keys(cases: &[(&str, &[&str])]) {
    on_connection(|connection| {
        for (line, keys) in cases {
            println!("{line}");
            let line = format!("COMMAND GETKEYS {line}");
            run(connection, &line, &array(keys));
        }
    });
}

#[test]
fn unknown_options_before_streams() {
    check_keys(&[
        ("XREAD STREAMS a b 0 0", &["a", "b"]),
        ("XREAD TEXT STREAMS a 0", &["a"]),
        ("XREAD TEXT 1 2 STREAMS a b 0 0", &["a", "b"]),
        ("xread text streams a 0", &["a"]),
        ("XREADGROUP GROUP g c STREAMS a >", &["a"]),
        ("XREADGROUP GROUP g c TEXT STREAMS a >", &["a"]),
        ("XREADGROUP TEXT GROUP g c STREAMS a b > >", &["a", "b"]),
        ("xreadgroup group g c text streams a >", &["a"]),
    ]);
}

#[test]
fn options_without_their_values() {
    check_keys(&[
        ("XREAD COUNT STREAMS a 0", &["a"]),
        ("XREAD BLOCK STREAMS a 0", &["a"]),
        ("XREAD GROUP g STREAMS a 0", &["a"]),
        ("XREAD COUNT text STREAMS a 0", &["a"]),
        ("XREADGROUP GROUP g c COUNT STREAMS a >", &["a"]),
        ("XREADGROUP GROUP g c BLOCK STREAMS a >", &["a"]),
    ]);
}

#[test]
fn the_first_word_streams_is_used() {
    check_keys(&[
        ("XREAD STREAMS STREAMS 0", &["STREAMS"]),
        ("XREAD STREAMS STREAMS a 0", &["STREAMS"]),
        ("XREAD COUNT STREAMS STREAMS a 0", &["STREAMS"]),
        ("XREAD STREAMS a STREAMS 0 0", &["a", "STREAMS"]),
        ("XREADGROUP GROUP g c STREAMS STREAMS a 0", &["STREAMS"]),
    ]);
}

#[test]
fn the_name_of_a_group_is_not_the_word_streams() {
    check_keys(&[
        ("XREADGROUP GROUP STREAMS c TEXT STREAMS a >", &["a"]),
        ("XREADGROUP GROUP STREAMS STREAMS STREAMS a >", &["a"]),
        ("XREADGROUP GROUP g STREAMS TEXT STREAMS a >", &["a"]),
    ]);
}

#[test]
fn an_odd_number_of_words_after_streams() {
    check_keys(&[
        ("XREAD STREAMS a b 0", &["a"]),
        ("XREAD STREAMS a b c d 0", &["a", "b"]),
        ("XREADGROUP GROUP g c STREAMS a b >", &["a"]),
    ]);
}

#[test]
fn no_keys_after_streams() {
    on_connection(|connection| {
        for line in [
            "XREAD COUNT 1 STREAMS",
            "XREAD COUNT 1 STREAMS a",
            "XREAD TEXT 1 2",
            "XREADGROUP GROUP g c COUNT 1 STREAMS",
            "XREADGROUP GROUP g STREAMS a b > >",
            "XREADGROUP GROUP g c COUNT 1 a >",
        ] {
            println!("{line}");
            run(connection, &format!("COMMAND GETKEYS {line}"), WRONG_COUNT);
        }
    });
}
