use support::{bulk, exchange, on_connection, until_closed};

const QUOTES_ERROR: &[u8] = b"-ERR Protocol error: unbalanced quotes in request\r\n";

fn check_words(cases: &[(&[u8], &[u8])]) {
    on_connection(|connection| {
        for (sent, word) in cases {
            for line_end in [b"\r\n".as_slice(), b"\n"] {
                let request = [b"PING ", *sent, line_end].concat();
                exchange(connection, &request, &bulk(word));
            }
        }
    });
}

fn check_unbalanced(cases: &[&[u8]]) {
    for sent in cases {
        for line_end in [b"\r\n".as_slice(), b"\n"] {
            let request = [b"PING ", *sent, line_end].concat();
            until_closed(|connection| exchange(connection, &request, QUOTES_ERROR));
        }
    }
}

#[test]
fn escapes_inside_double_quotes() {
    check_words(&[
        (br#""a\nb""#, b"a\nb"),
        (br#""a\rb""#, b"a\rb"),
        (br#""a\tb""#, b"a\tb"),
        (br#""a\ab""#, b"a\x07b"),
        (br#""a\bb""#, b"a\x08b"),
        (br#""a\"b""#, b"a\"b"),
        (br#""a\\b""#, b"a\\b"),
        (br#""a\\""#, b"a\\"),
        (br#""a\\nb""#, b"a\\nb"),
    ]);
}

#[test]
fn hexadecimal_bytes_inside_double_quotes() {
    check_words(&[
        (br#""\x41""#, b"A"),
        (br#""\x00\xff\xAf1""#, b"\x00\xff\xaf1"),
        (br#""\x22\x5cn""#, b"\"\\n"),
    ]);
}

#[test]
fn unknown_escapes_inside_double_quotes() {
    check_words(&[
        (br#""a\qb""#, b"aqb"),
        (br#""a\Nb""#, b"aNb"),
        (br#""a\0b""#, b"a0b"),
        (br#""a\'b""#, b"a'b"),
        (br#""\X41""#, b"X41"),
    ]);
}

#[test]
fn broken_hexadecimal_bytes_inside_double_quotes() {
    check_words(&[
        (br#""\x""#, b"x"),
        (br#""\x4""#, b"x4"),
        (br#""\xg1""#, b"xg1"),
        (br#""\x4g""#, b"x4g"),
        (br#""\x+4""#, b"x+4"),
    ]);
}

#[test]
fn backslashes_inside_single_quotes() {
    check_words(&[
        (br"'a\nb'", br"a\nb"),
        (br"'\x41'", br"\x41"),
        (br"'a\\b'", br"a\\b"),
        (br"'a\\'", br"a\\"),
        (br#"'a\"b'"#, br#"a\"b"#),
        (br"'a\'b'", b"a'b"),
        (br"'\''", b"'"),
    ]);
}

#[test]
fn backslashes_outside_of_quotes() {
    check_words(&[
        (br"a\nb", br"a\nb"),
        (br"\x41", br"\x41"),
        (br"a\\b", br"a\\b"),
        (br"a\'b c'", br"a\b c"),
        (br#"a\"b c""#, br"a\b c"),
    ]);
}

#[test]
fn text_after_a_closing_quote() {
    check_words(&[
        (br#""a b"c"#, b"a bc"),
        (br"'a b'c", b"a bc"),
        (br#""a""b""#, b"ab"),
        (br"'a''b'", b"ab"),
        (br#""a"'b'"#, b"ab"),
        (br#"""a"#, b"a"),
        (br"''a", b"a"),
    ]);
}

#[test]
fn quotes_in_the_middle_of_a_word() {
    check_words(&[
        (br#"a"b c"d"#, b"ab cd"),
        (br"a'b c'd", b"ab cd"),
        (br#"a"\n"b"#, b"a\nb"),
        (br"a'\n'b", br"a\nb"),
        (br#"a"""#, b"a"),
        (br"a''", b"a"),
    ]);
}

#[test]
fn backslash_at_the_end_of_the_line() {
    check_words(&[
        (br"\", br"\"),
        (br"a\", br"a\"),
        (br"a\\", br"a\\"),
        (br#""a"\"#, br"a\"),
        (br"'a'\", br"a\"),
    ]);
    check_unbalanced(&[br#""a\"#, br"'a\"]);
}

#[test]
fn escaped_quote_at_the_end_of_the_line_closes() {
    check_words(&[
        (br#""a\""#, br"a\"),
        (br"'a\'", br"a\"),
        (br#""a\"\""#, br#"a"\"#),
        (br"'a\'\'", br"a'\"),
    ]);
    check_unbalanced(&[br#""a\" "#, br"'a\' ", br#""a\"b"#, br"'a\'b"]);
}
