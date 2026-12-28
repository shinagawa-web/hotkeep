use support::{
    Connection, MISSING, OK, array, bulk, check, expect_members, on_connection, request, run,
};

const NOT_A_NUMBER: &[u8] = b"-ERR One or more scores can't be converted into double\r\n";
const COMMANDS: [&str; 3] = ["SORT", "SORT_RO", "sort"];
const SIZE: usize = 300;

fn reply(text: &str) -> Vec<u8> {
    let values: Vec<_> = text.split_whitespace().collect();
    let mut reply = format!("*{}\r\n", values.len()).into_bytes();
    for value in values {
        match value {
            "nil" => reply.extend(MISSING),
            _ => reply.extend(bulk(value.as_bytes())),
        }
    }
    reply
}

fn integer(number: usize) -> Vec<u8> {
    format!(":{number}\r\n").into_bytes()
}

fn expect_sorted(connection: &mut Connection, key: &str, sorts: &[(&str, &str)]) {
    for command in COMMANDS {
        for (options, expected) in sorts {
            let line = format!("{command} {key} {options}");
            run(connection, &line, &reply(expected));
        }
    }
}

#[test]
fn by_the_values_of_other_keys() {
    on_connection(|connection| {
        run(connection, "RPUSH by 1 2 3", b":3\r\n");
        run(connection, "MSET by-w1 30 by-w2 4.5 by-w3 20", OK);
        let sorts = [
            ("BY by-w*", "2 3 1"),
            ("by by-w*", "2 3 1"),
            ("BY by-w* DESC", "1 3 2"),
            ("BY by-w* ALPHA", "3 1 2"),
            ("BY by-w* LIMIT 1 2", "3 1"),
            ("LIMIT 0 1 DESC BY by-w*", "1"),
            ("BY none-* BY by-w*", "2 3 1"),
        ];
        expect_sorted(connection, "by", &sorts);
    });
}

#[test]
fn by_a_field_of_other_keys() {
    on_connection(|connection| {
        run(connection, "SADD fields a b c", b":3\r\n");
        run(connection, "HSET fields-a w 3 name uno", b":2\r\n");
        run(connection, "HSET fields-b w 1 name dos", b":2\r\n");
        run(connection, "HSET fields-c w 20", b":1\r\n");
        let sorts = [
            ("BY fields-*->w", "b a c"),
            ("BY fields-*->w DESC", "c a b"),
            ("BY fields-*->w ALPHA", "b c a"),
            ("BY fields-*->w GET fields-*->name", "dos uno nil"),
            (
                "BY fields-*->w GET # GET fields-*->name GET fields-*->w",
                "b dos 1 a uno 3 c nil 20",
            ),
        ];
        expect_sorted(connection, "fields", &sorts);
    });
}

#[test]
fn a_missing_weight_is_zero() {
    on_connection(|connection| {
        run(connection, "RPUSH zero a b c", b":3\r\n");
        run(connection, "MSET zero-a 5 zero-c -5", OK);
        run(connection, "HSET zero-h-a w 5", b":1\r\n");
        run(connection, "HSET zero-h-b other 9", b":1\r\n");
        run(connection, "HSET zero-h-c w -5", b":1\r\n");
        let sorts = [
            ("BY zero-*", "c b a"),
            ("BY zero-* DESC", "a b c"),
            ("BY zero-h-*->w", "c b a"),
            ("BY zero-h-*->w DESC", "a b c"),
        ];
        expect_sorted(connection, "zero", &sorts);
    });
}

#[test]
fn weights_that_are_not_numbers() {
    on_connection(|connection| {
        run(connection, "RPUSH words 1 2 3", b":3\r\n");
        run(connection, "MSET words-1 pear words-2 7 words-3 apple", OK);
        run(connection, "HSET words-h-1 w pear", b":1\r\n");
        for command in COMMANDS {
            for options in [
                "BY words-*",
                "BY words-* DESC",
                "BY words-* LIMIT 0 0",
                "BY words-h-*->w",
            ] {
                let line = format!("{command} words {options}");
                run(connection, &line, NOT_A_NUMBER);
            }
        }
        let sorts = [
            ("BY words-* ALPHA", "2 3 1"),
            ("BY words-* ALPHA DESC", "1 3 2"),
        ];
        expect_sorted(connection, "words", &sorts);
    });
}

#[test]
fn elements_with_a_weight_need_not_be_numbers() {
    check(&[
        ("RPUSH named x y", b":2\r\n"),
        ("MSET named-x 2 named-y 1", OK),
        ("SORT named", NOT_A_NUMBER),
        ("SORT named BY named-*", &reply("y x")),
    ]);
}

#[test]
fn a_pattern_without_a_star_keeps_the_order_of_a_list() {
    on_connection(|connection| {
        run(connection, "RPUSH kept b 3 a 1", b":4\r\n");
        run(connection, "MSET kept-w 1 kept-b 4 kept-3 3", OK);
        let sorts = [
            ("BY nosort", "b 3 a 1"),
            ("BY kept-w", "b 3 a 1"),
            ("BY nosort ALPHA", "b 3 a 1"),
            ("BY nosort LIMIT 1 2", "3 a"),
            ("BY nosort LIMIT 3 9", "1"),
            ("BY nosort LIMIT 4 1", ""),
            ("BY nosort LIMIT 1 0", ""),
            ("BY nosort GET # GET kept-*", "b 4 3 3 a nil 1 nil"),
            ("BY nosort BY kept-*", "b 3 a 1"),
            ("BY kept-* BY nosort", "b 3 a 1"),
        ];
        expect_sorted(connection, "kept", &sorts);
    });
}

#[test]
fn a_pattern_without_a_star_keeps_the_order_of_a_sorted_set() {
    on_connection(|connection| {
        run(connection, "ZADD ranked 1 c 2 a 3 b 4 d", b":4\r\n");
        let sorts = [
            ("BY nosort", "c a b d"),
            ("BY nosort ASC", "c a b d"),
            ("BY nosort DESC", "d b a c"),
            ("BY nosort LIMIT 1 2", "a b"),
            ("BY nosort DESC LIMIT 1 2", "b a"),
            ("BY nosort DESC LIMIT 0 1", "d"),
            ("BY nosort LIMIT 2 -1", "b d"),
            ("BY nosort DESC LIMIT -5 1", "d"),
            ("BY nosort DESC LIMIT 4 1", ""),
        ];
        expect_sorted(connection, "ranked", &sorts);
    });
}

#[test]
fn a_large_sorted_set_keeps_its_order() {
    let members: Vec<_> = (0..SIZE).map(|number| format!("m{number}")).collect();
    let turned: Vec<_> = members.iter().rev().collect();
    let mut add = "ZADD large-ranked".to_string();
    for (score, member) in members.iter().enumerate() {
        add += &format!(" {score} {member}");
    }
    check(&[
        (&add, &integer(SIZE)),
        ("SORT large-ranked BY nosort", &array(&members)),
        ("SORT large-ranked BY nosort DESC", &array(&turned)),
        (
            "SORT large-ranked BY nosort LIMIT 200 50",
            &array(&members[200..250]),
        ),
        (
            "SORT large-ranked BY nosort DESC LIMIT 290 50",
            &array(&turned[290..]),
        ),
    ]);
}

#[test]
fn a_pattern_without_a_star_gives_all_members_of_a_set() {
    on_connection(|connection| {
        run(connection, "SADD unsorted a b c", b":3\r\n");
        for command in COMMANDS {
            let line = format!("{command} unsorted BY nosort");
            let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
            connection.send(&request(&words));
            expect_members(connection, b"*3\r\n", &["a", "b", "c"]);
        }
    });
}

#[test]
fn get_the_values_of_other_keys() {
    on_connection(|connection| {
        run(connection, "RPUSH got 2 1 3", b":3\r\n");
        run(connection, "MSET got-1 one got-3 three got-x-1-y mid", OK);
        let sorts = [
            ("GET got-*", "one nil three"),
            ("get got-* desc", "three nil one"),
            ("GET #", "1 2 3"),
            ("GET # GET #", "1 1 2 2 3 3"),
            ("GET # GET got-*", "1 one 2 nil 3 three"),
            ("GET got-* GET #", "one 1 nil 2 three 3"),
            ("GET got-x-*-y", "mid nil nil"),
            ("GET got-* LIMIT 1 2", "nil three"),
            ("GET # GET got-* LIMIT 0 1", "1 one"),
            ("GET got-* LIMIT 3 1", ""),
        ];
        expect_sorted(connection, "got", &sorts);
    });
}

#[test]
fn get_without_a_star_gives_nothing() {
    on_connection(|connection| {
        run(connection, "RPUSH constant 1 2", b":2\r\n");
        run(connection, "SET constant-1 one", OK);
        let sorts = [
            ("GET constant-1", "nil nil"),
            ("GET ##", "nil nil"),
            ("GET #*", "nil nil"),
        ];
        expect_sorted(connection, "constant", &sorts);
    });
}

#[test]
fn only_the_first_star_is_replaced() {
    on_connection(|connection| {
        run(connection, "RPUSH stars 1 2", b":2\r\n");
        run(connection, "MSET stars-1-* one stars-1-1 wrong", OK);
        run(connection, "HSET stars-h-2 * two 2 wrong", b":2\r\n");
        let sorts = [
            ("GET stars-*-*", "one nil"),
            ("GET stars-h-*->*", "nil two"),
        ];
        expect_sorted(connection, "stars", &sorts);
    });
}

#[test]
fn arrows_in_patterns() {
    on_connection(|connection| {
        run(connection, "RPUSH arrows 1 2", b":2\r\n");
        run(connection, "MSET arrows->1 before arrows-1-> last", OK);
        run(connection, "HSET arrows-h-1 a->b twice", b":1\r\n");
        let sorts = [
            ("GET arrows->*", "before nil"),
            ("GET arrows-*->", "last nil"),
            ("GET arrows-h-*->a->b", "twice nil"),
        ];
        expect_sorted(connection, "arrows", &sorts);
    });
}

#[test]
fn patterns_that_find_keys_of_another_type() {
    on_connection(|connection| {
        run(connection, "RPUSH other 1 2 3", b":3\r\n");
        run(connection, "HSET other-1 f v", b":1\r\n");
        run(connection, "RPUSH other-2 v", b":1\r\n");
        run(connection, "SET other-3 5", OK);
        let sorts = [
            ("GET other-*", "nil nil 5"),
            ("GET other-*->f", "v nil nil"),
            ("BY other-* DESC LIMIT 0 1", "3"),
        ];
        expect_sorted(connection, "other", &sorts);
    });
}

#[test]
fn changed_values_and_numbers_are_seen() {
    check(&[
        ("RPUSH changed 1 2", b":2\r\n"),
        ("MSET changed-1 10 changed-2 20", OK),
        ("SORT changed BY changed-* GET changed-*", &reply("10 20")),
        ("INCRBY changed-1 15", b":25\r\n"),
        ("SORT changed BY changed-* GET changed-*", &reply("20 25")),
        ("DEL changed-2", b":1\r\n"),
        ("SORT changed BY changed-* GET changed-*", &reply("nil 25")),
    ]);
}

#[test]
fn inside_a_transaction() {
    let exec = [
        b"*3\r\n+OK\r\n".to_vec(),
        reply("2 two 1 nil"),
        NOT_A_NUMBER.to_vec(),
    ];
    check(&[
        ("RPUSH queued 1 2", b":2\r\n"),
        ("MULTI", OK),
        ("MSET queued-w1 9 queued-w2 8 queued-2 two", b"+QUEUED\r\n"),
        (
            "SORT queued BY queued-w* GET # GET queued-*",
            b"+QUEUED\r\n",
        ),
        ("SORT queued BY queued-*", b"+QUEUED\r\n"),
        ("EXEC", &exec.concat()),
    ]);
}
