use support::{exchange, on_connection, request};

fn check(words: &[&[u8]], reply: &[u8]) {
    on_connection(|connection| exchange(connection, &request(words), reply));
}

#[test]
fn unknown_words_of_a_list_keep_their_bytes() {
    check(
        &[b"FUNCTION", b"LIST", b"a\xff\xfe\xe9b"],
        b"-ERR Unknown argument a\xff\xfe\xe9b\r\n",
    );
    check(
        &[b"FUNCTION", b"LIST", b"WITHCODE", b"\xe9\r\n"],
        b"-ERR Unknown argument \xe9  \r\n",
    );
}

#[test]
fn unknown_options_of_a_load_keep_their_bytes() {
    check(
        &[b"FUNCTION", b"LOAD", b"a\xff\xe9b", b"#!lua name=unread\n"],
        b"-ERR Unknown option given: a\xff\xe9b\r\n",
    );
}
