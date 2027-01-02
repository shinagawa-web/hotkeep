use support::{array, on_connection, run};

const WRONG_WORDS: &[u8] = b"-ERR Invalid arguments specified for command\r\n";

fn check(line: &str, reply: &[u8]) {
    println!("{line}");
    on_connection(|connection| {
        run(
            connection,
            &format!("COMMAND GETKEYS XREADGROUP {line}"),
            reply,
        );
    });
}

#[test]
fn an_earlier_word_streams_is_used_when_one_word_follows_the_last() {
    for (line, keys) in [
        ("STREAMS a b c d STREAMS e", &["a", "b", "c"][..]),
        ("NOACK STREAMS a b c d STREAMS x", &["a", "b", "c"]),
        ("COUNT 1 STREAMS a b STREAMS x", &["a", "b"]),
        ("COUNT x STREAMS a b STREAMS x", &["a", "b"]),
        ("BLOCK x STREAMS a b STREAMS x", &["a", "b"]),
        ("noack noack streams a b streams d", &["a", "b"]),
    ] {
        check(line, &array(keys));
    }
}

#[test]
fn an_earlier_word_streams_is_not_used_after_wrong_options() {
    for line in [
        "FOO STREAMS a b c STREAMS d",
        "GROUP g STREAMS a b STREAMS x",
        "COUNT STREAMS a b c STREAMS x",
        "GROUP g c COUNT STREAMS STREAMS",
    ] {
        check(line, WRONG_WORDS);
    }
}

#[test]
fn an_earlier_word_streams_is_not_used_with_other_numbers_of_words() {
    for line in [
        "STREAMS a b c d e STREAMS f",
        "STREAMS a b c d STREAMS",
        "STREAMS a b c d e STREAMS",
        "STREAMS a b c d e f",
    ] {
        check(line, WRONG_WORDS);
    }
    check("STREAMS a b c d STREAMS e f", &array(&["e"]));
}
