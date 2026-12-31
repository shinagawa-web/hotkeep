use support::{exchange, on_connection, request};

const ALONE: &str =
    "-ERR syntax error, LIMIT cannot be used without specifying a trimming strategy\r\n";
const NOT_ABOUT: &str = "-ERR syntax error, LIMIT cannot be used without the special ~ option\r\n";
const BAD_ID: &str = "-ERR Invalid stream ID specified as stream command argument\r\n";
const SYNTAX: &str = "-ERR syntax error\r\n";

fn check(words: &[&str], reply: &str) {
    println!("{words:?}");
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    on_connection(|connection| exchange(connection, &request(&words), reply.as_bytes()));
}

#[test]
fn xadd_reads_the_id_before_it_refuses_a_limit() {
    check(&["XADD", "x", "LIMIT", "1", "abc", "a", "b"], BAD_ID);
    check(&["XADD", "x", "LIMIT", "1", "MAXLEN"], BAD_ID);
    check(
        &["XADD", "x", "NOMKSTREAM", "LIMIT", "1", "abc", "a"],
        BAD_ID,
    );
    check(
        &["XADD", "x", "MAXLEN", "5", "LIMIT", "1", "abc", "a"],
        BAD_ID,
    );
    check(&["XADD", "x", "LIMIT", "1", "5-5", "a", "b"], ALONE);
    check(&["XADD", "x", "LIMIT", "1", "NOMKSTREAM"], ALONE);
    check(
        &["XADD", "x", "MAXLEN", "5", "LIMIT", "1", "*", "a"],
        NOT_ABOUT,
    );
}

#[test]
fn xtrim_reads_all_words_before_it_refuses_a_limit() {
    check(&["XTRIM", "x", "LIMIT", "1", "abc"], SYNTAX);
    check(&["XTRIM", "x", "LIMIT", "1", "MAXLEN"], SYNTAX);
    check(&["XTRIM", "x", "MAXLEN", "5", "LIMIT", "1", "abc"], SYNTAX);
    check(&["XTRIM", "x", "LIMIT", "1"], ALONE);
    check(&["XTRIM", "x", "MAXLEN", "5", "LIMIT", "1"], NOT_ABOUT);
}
