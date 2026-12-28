use support::{OK, array, expect_list, on_connection, run};

fn check_orders(make: &[(&str, &[u8])], orders: &[(&str, &str)]) {
    on_connection(|connection| {
        for (line, reply) in make {
            run(connection, line, reply);
        }
        for (line, expected) in orders {
            println!("{line}");
            let values: Vec<_> = expected.split_whitespace().collect();
            run(connection, line, &array(&values));
        }
    });
}

fn check_stored(make: &[(&str, &[u8])], to: &str, orders: &[(&str, &str)]) {
    on_connection(|connection| {
        for (line, reply) in make {
            run(connection, line, reply);
        }
        for (line, expected) in orders {
            println!("{line}");
            let values: Vec<_> = expected.split(' ').collect();
            let count = format!(":{}\r\n", values.len());
            run(connection, &format!("{line} STORE {to}"), count.as_bytes());
            expect_list(connection, to.as_bytes(), &values);
        }
    });
}

#[test]
fn texts_without_a_value_keep_their_order() {
    check_orders(
        &[
            ("RPUSH none-short 3 1.5", b":2\r\n"),
            ("RPUSH none 3 1.5 2 b a 9 0 b", b":8\r\n"),
        ],
        &[
            ("SORT none-short ALPHA BY none-w*", "3 1.5"),
            ("SORT none-short ALPHA BY none-w* DESC", "3 1.5"),
            ("SORT none ALPHA BY none-w*", "3 1.5 2 b a 9 0 b"),
            ("SORT none ALPHA BY none-w* DESC", "3 1.5 2 b a 9 0 b"),
            ("SORT none ALPHA BY none-w*->field", "3 1.5 2 b a 9 0 b"),
            ("SORT_RO none ALPHA BY none-w*", "3 1.5 2 b a 9 0 b"),
        ],
    );
}

#[test]
fn equal_texts_keep_their_order() {
    check_orders(
        &[
            ("RPUSH equal 3 1.5 2 b a 9 0", b":7\r\n"),
            (
                "MSET equal-w3 x equal-w2 x equal-wa x equal-wb y equal-w9 a",
                OK,
            ),
        ],
        &[
            ("SORT equal ALPHA BY equal-w*", "1.5 0 9 3 2 a b"),
            ("SORT equal ALPHA BY equal-w* DESC", "b 3 2 a 9 1.5 0"),
        ],
    );
}

#[test]
fn a_sorted_set_without_values_keeps_its_order() {
    check_orders(
        &[("ZADD scores 1 c 2 a 3 b", b":3\r\n")],
        &[
            ("SORT scores ALPHA BY scores-w*", "c a b"),
            ("SORT scores ALPHA BY scores-w* DESC", "c a b"),
        ],
    );
}

#[test]
fn equal_numbers_are_sorted_by_their_text() {
    check_orders(
        &[
            ("RPUSH numbers 3 1 2 20 10", b":5\r\n"),
            (
                "MSET numbers-w3 5 numbers-w1 5 numbers-w2 1 numbers-w20 5",
                OK,
            ),
        ],
        &[
            ("SORT numbers BY numbers-w*", "10 2 1 20 3"),
            ("SORT numbers BY numbers-w* DESC", "3 20 1 2 10"),
            ("SORT numbers BY numbers-none*", "1 10 2 20 3"),
        ],
    );
}

#[test]
fn a_list_without_values_is_stored_in_its_order() {
    check_stored(
        &[("RPUSH kept a b a A", b":4\r\n")],
        "kept-to",
        &[
            ("SORT kept ALPHA BY kept-w*", "a b a A"),
            ("SORT kept ALPHA BY kept-w* DESC", "a b a A"),
        ],
    );
}

#[test]
fn a_set_is_stored_sorted() {
    check_stored(
        &[
            ("SADD set c a b", b":3\r\n"),
            ("SADD set-numbers 10 9 2 1", b":4\r\n"),
            ("MSET set-wa 1 set-wb 2 set-wc 3", OK),
        ],
        "set-to",
        &[
            ("SORT set BY x", "a b c"),
            ("SORT set BY x DESC", "c b a"),
            ("SORT set BY x ALPHA", "a b c"),
            ("SORT set BY x LIMIT 1 2", "b c"),
            ("SORT set BY x DESC LIMIT 0 2", "c b"),
            ("SORT set BY x GET set-w* GET #", "1 a 2 b 3 c"),
            ("SORT set-numbers BY x", "1 10 2 9"),
            ("SORT set-numbers BY x DESC", "9 2 10 1"),
        ],
    );
}

#[test]
fn a_large_set_is_stored_sorted() {
    let members: Vec<_> = (0..1000).map(|number| format!("m{number:03}")).collect();
    let mixed: Vec<_> = (0..1000)
        .map(|number| members[number * 7 % 1000].as_str())
        .collect();
    on_connection(|connection| {
        let line = format!("SADD large {}", mixed.join(" "));
        run(connection, &line, b":1000\r\n");
        run(connection, "SORT large BY x STORE large-to", b":1000\r\n");
        expect_list(connection, b"large-to", &members);
    });
}

#[test]
fn a_list_is_reversed() {
    check_orders(
        &[
            ("RPUSH list 3 1 2", b":3\r\n"),
            ("MSET list-w3 c list-w1 a list-w2 b", OK),
        ],
        &[
            ("SORT list BY x", "3 1 2"),
            ("SORT list BY x ASC", "3 1 2"),
            ("SORT list BY x DESC", "2 1 3"),
            ("SORT list BY x DESC ALPHA", "2 1 3"),
            ("SORT list BY x DESC ASC", "3 1 2"),
            ("SORT list BY x DESC GET # GET list-w*", "2 b 1 a 3 c"),
            ("SORT_RO list BY x DESC", "2 1 3"),
        ],
    );
}

#[test]
fn a_list_is_reversed_before_the_limit() {
    check_orders(
        &[("RPUSH limit 3 1 2", b":3\r\n")],
        &[
            ("SORT limit BY x DESC LIMIT 0 1", "2"),
            ("SORT limit BY x DESC LIMIT 1 1", "1"),
            ("SORT limit BY x DESC LIMIT 1 2", "1 3"),
            ("SORT limit BY x DESC LIMIT 1 -1", "1 3"),
            ("SORT limit BY x DESC LIMIT 2 5", "3"),
            ("SORT limit BY x DESC LIMIT -1 2", "2 1"),
            ("SORT limit BY x DESC LIMIT 0 0", ""),
            ("SORT limit BY x DESC LIMIT 5 2", ""),
            ("SORT_RO limit BY x DESC LIMIT 0 2", "2 1"),
        ],
    );
}

#[test]
fn a_list_is_stored_reversed() {
    check_stored(
        &[("RPUSH reversed 3 1 2", b":3\r\n")],
        "reversed-to",
        &[
            ("SORT reversed BY x", "3 1 2"),
            ("SORT reversed BY x DESC", "2 1 3"),
            ("SORT reversed BY x DESC LIMIT 1 2", "1 3"),
        ],
    );
}

#[test]
fn a_sorted_set_is_reversed() {
    let make: &[(&str, &[u8])] = &[("ZADD zset 1 c 2 a 3 b 4 d", b":4\r\n")];
    let orders = [
        ("SORT zset BY x", "c a b d"),
        ("SORT zset BY x DESC", "d b a c"),
        ("SORT zset BY x LIMIT 1 2", "a b"),
        ("SORT zset BY x DESC LIMIT 0 1", "d"),
        ("SORT zset BY x DESC LIMIT 1 2", "b a"),
        ("SORT zset BY x DESC LIMIT 3 5", "c"),
    ];
    check_orders(make, &orders);
    check_stored(&[], "zset-to", &orders);
}
