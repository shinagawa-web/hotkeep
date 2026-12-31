use support::{exchange, on_connection, request};

const FEW_CORNERS: &str = "-ERR GEOSEARCH BYPOLYGON must have at least 3 vertices\r\n";
const NOT_CORNERS: &str = "-ERR invalid number of vertices\r\n";

fn check(words: &[&str], reply: &str) {
    println!("{words:?}");
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    on_connection(|connection| exchange(connection, &request(&words), reply.as_bytes()));
}

fn check_polygon(words: &[&str], reply: &str) {
    let start = ["GEOSEARCH", "missing", "ASC", "WITHDIST", "BYPOLYGON"];
    check(&[&start, words].concat(), reply);
}

#[test]
fn the_number_of_corners_has_32_bits() {
    let places = ["1", "1", "2", "2"];
    for count in ["-2147483649", "2147483648", "a"] {
        check_polygon(&[&[count], &places[..]].concat(), NOT_CORNERS);
    }
    for count in ["-2147483648", "2147483647", "2"] {
        check_polygon(&[&[count], &places[..]].concat(), FEW_CORNERS);
    }
}

#[test]
fn a_polygon_needs_a_word_after_the_number_of_corners() {
    let start = ["GEOSEARCH", "missing", "ASC", "WITHDIST", "ASC"];
    let error = "-ERR syntax error\r\n";
    for count in ["1", "a"] {
        check(&[&start[..], &["BYPOLYGON", count]].concat(), error);
    }
    check_polygon(&["1", "1"], FEW_CORNERS);
}
