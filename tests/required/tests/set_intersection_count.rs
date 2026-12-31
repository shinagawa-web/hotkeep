use support::{Connection, OK, check, exchange, expect_set, on_connection, request, run};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const LIMIT: &[u8] = b"-ERR LIMIT can't be negative\r\n";
const NO_KEYS: &[u8] = b"-ERR numkeys should be greater than 0\r\n";
const TOO_FEW: &[u8] = b"-ERR Number of keys can't be greater than number of args\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const COUNT: &[u8] = b"-ERR wrong number of arguments for 'sintercard' command\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";

fn add(connection: &mut Connection, key: &str, members: &str) {
    let reply = format!(":{}\r\n", members.split(' ').count());
    run(
        connection,
        &format!("SADD {key} {members}"),
        reply.as_bytes(),
    );
}

fn add_numbers(connection: &mut Connection, key: &str, start: &str, step: usize) {
    let members: Vec<_> = (0..1200)
        .step_by(step)
        .map(|number| format!("{start}{number}"))
        .collect();
    add(connection, key, &members.join(" "));
}

fn check_counts(connection: &mut Connection, counts: &[(&str, usize)]) {
    for (arguments, count) in counts {
        let reply = format!(":{count}\r\n");
        run(
            connection,
            &format!("SINTERCARD {arguments}"),
            reply.as_bytes(),
        );
    }
}

fn check_errors(connection: &mut Connection, errors: &[(&str, &[u8])]) {
    for (arguments, error) in errors {
        println!("{arguments}");
        run(connection, &format!("SINTERCARD {arguments}"), error);
    }
}

#[test]
fn one_and_many_sets() {
    on_connection(|connection| {
        add(connection, "many-a", "a b c d");
        add(connection, "many-b", "b c d e");
        add(connection, "many-c", "c d f");
        add(connection, "many-d", "x y");
        check_counts(
            connection,
            &[
                ("1 many-a", 4),
                ("2 many-a many-b", 3),
                ("2 many-b many-a", 3),
                ("3 many-a many-b many-c", 2),
                ("2 many-a many-a", 4),
                ("3 many-c many-a many-c", 2),
                ("2 many-a many-d", 0),
                ("4 many-a many-b many-c many-d", 0),
            ],
        );
        run(connection, "sintercard 2 many-a many-b", b":3\r\n");
        expect_set(connection, b"many-a", &["a", "b", "c", "d"]);
        expect_set(connection, b"many-c", &["c", "d", "f"]);
    });
}

#[test]
fn numbers_and_text() {
    on_connection(|connection| {
        add(connection, "mixed-numbers", "1 2 3");
        add(connection, "mixed-more", "2 3 4");
        add(connection, "mixed-text", "3 03 text 2");
        check_counts(
            connection,
            &[
                ("1 mixed-numbers", 3),
                ("2 mixed-numbers mixed-more", 2),
                ("2 mixed-numbers mixed-text", 2),
                ("3 mixed-text mixed-more mixed-numbers", 2),
                ("2 mixed-text mixed-numbers LIMIT 1", 1),
            ],
        );
    });
}

#[test]
fn limits() {
    on_connection(|connection| {
        add(connection, "limit-a", "a b c d");
        add(connection, "limit-b", "b c d e");
        check_counts(
            connection,
            &[
                ("2 limit-a limit-b LIMIT 0", 3),
                ("2 limit-a limit-b LIMIT 1", 1),
                ("2 limit-a limit-b LIMIT 2", 2),
                ("2 limit-a limit-b LIMIT 3", 3),
                ("2 limit-a limit-b LIMIT 4", 3),
                ("2 limit-a limit-b LIMIT 9223372036854775807", 3),
                ("2 limit-a limit-b limit 1", 1),
                ("1 limit-a LIMIT 0", 4),
                ("1 limit-a LIMIT 2", 2),
                ("1 limit-a LIMIT 5", 4),
                ("1 limit-a LIMIT 1 LIMIT 2", 2),
                ("1 limit-a LIMIT 2 limit 0", 4),
                ("1 limit-missing LIMIT 2", 0),
            ],
        );
    });
}

#[test]
fn large_sets() {
    on_connection(|connection| {
        for (start, name) in [("", "numbers"), ("member-", "text")] {
            let keys = [1, 2, 3].map(|step| format!("large-{name}-{step}"));
            for (key, step) in keys.iter().zip(1..) {
                add_numbers(connection, key, start, step);
            }
            let [all, second, third] = &keys;
            for (arguments, count) in [
                (format!("1 {all}"), 1200),
                (format!("2 {all} {second}"), 600),
                (format!("3 {all} {second} {third}"), 200),
                (format!("3 {third} {second} {all} LIMIT 150"), 150),
                (format!("3 {third} {second} {all} LIMIT 201"), 200),
                (format!("1 {all} LIMIT 1000"), 1000),
            ] {
                check_counts(connection, &[(&arguments, count)]);
            }
        }
    });
}

#[test]
fn missing_keys() {
    on_connection(|connection| {
        add(connection, "missing-a", "a b");
        check_counts(
            connection,
            &[
                ("1 missing-none", 0),
                ("2 missing-none missing-other", 0),
                ("2 missing-a missing-none", 0),
                ("2 missing-none missing-a", 0),
                ("3 missing-a missing-none missing-a", 0),
            ],
        );
        run(connection, "EXISTS missing-none missing-other", ZERO);
        run(connection, "SREM missing-a a b", b":2\r\n");
        check_counts(connection, &[("1 missing-a", 0)]);
    });
}

#[test]
fn keys_named_like_the_option() {
    on_connection(|connection| {
        add(connection, "LIMIT", "a b c");
        add(connection, "2", "b c d");
        check_counts(
            connection,
            &[
                ("1 LIMIT", 3),
                ("1 LIMIT LIMIT 1", 1),
                ("2 LIMIT LIMIT LIMIT 2", 2),
                ("2 LIMIT 2", 2),
                ("3 names-none LIMIT 2", 0),
            ],
        );
    });
}

#[test]
fn wrong_numbers_of_keys() {
    on_connection(|connection| {
        add(connection, "numbers-a", "a b");
        check_errors(
            connection,
            &[
                ("0 numbers-a", NO_KEYS),
                ("-1 numbers-a", NO_KEYS),
                ("text numbers-a", NO_KEYS),
                ("1.5 numbers-a", NO_KEYS),
                ("01 numbers-a", NO_KEYS),
                (" numbers-a", NO_KEYS),
                ("9223372036854775808 numbers-a", NO_KEYS),
                ("2 numbers-a", TOO_FEW),
                ("4 numbers-a LIMIT 1", TOO_FEW),
                ("2147483647 numbers-a", TOO_FEW),
                ("1 numbers-a numbers-a", SYNTAX),
                ("1 numbers-a numbers-a LIMIT 1", SYNTAX),
            ],
        );
    });
}

#[test]
fn wrong_numbers_of_arguments() {
    check(&[
        ("SINTERCARD", COUNT),
        ("SINTERCARD 0", COUNT),
        ("SINTERCARD 1", COUNT),
        ("SINTERCARD text", COUNT),
    ]);
}

#[test]
fn wrong_limits_and_options() {
    on_connection(|connection| {
        add(connection, "options-a", "a b");
        check_errors(
            connection,
            &[
                ("1 options-a LIMIT -1", LIMIT),
                ("1 options-a LIMIT text", LIMIT),
                ("1 options-a LIMIT 1.5", LIMIT),
                ("1 options-a LIMIT 01", LIMIT),
                ("1 options-a LIMIT 9223372036854775808", LIMIT),
                ("1 options-a LIMIT 1 LIMIT -1", LIMIT),
                ("1 options-a LIMIT", SYNTAX),
                ("1 options-a LIMIT 1 LIMIT", SYNTAX),
                ("1 options-a text", SYNTAX),
                ("1 options-a text 1", SYNTAX),
                ("1 options-a LIMIT 1 text", SYNTAX),
            ],
        );
    });
}

#[test]
fn wrong_types() {
    on_connection(|connection| {
        add(connection, "types-a", "a b");
        run(connection, "SET types-string value", OK);
        run(connection, "RPUSH types-list a", ONE);
        run(connection, "HSET types-hash a b", ONE);
        run(connection, "ZADD types-sorted 1 a", ONE);
        check_errors(
            connection,
            &[
                ("1 types-string", WRONG_TYPE),
                ("1 types-list", WRONG_TYPE),
                ("1 types-hash", WRONG_TYPE),
                ("1 types-sorted", WRONG_TYPE),
                ("2 types-a types-string", WRONG_TYPE),
                ("2 types-string types-a", WRONG_TYPE),
                ("2 types-none types-string", WRONG_TYPE),
                ("2 types-string types-none", WRONG_TYPE),
                ("2 types-a types-string LIMIT 1", WRONG_TYPE),
            ],
        );
    });
}

#[test]
fn order_of_the_errors() {
    on_connection(|connection| {
        run(connection, "SET order-string value", OK);
        check_errors(
            connection,
            &[
                ("0 order-string text", NO_KEYS),
                ("0 order-string LIMIT -1", NO_KEYS),
                ("5 order-string LIMIT -1", TOO_FEW),
                ("1 order-string LIMIT -1", LIMIT),
                ("1 order-string text", SYNTAX),
                ("1 order-string LIMIT", SYNTAX),
                ("1 order-string LIMIT -1 text", LIMIT),
                ("1 order-string text LIMIT -1", SYNTAX),
            ],
        );
    });
}

#[test]
fn inside_multi() {
    on_connection(|connection| {
        run(connection, "SET multi-string value", OK);
        run(connection, "MULTI", OK);
        for line in [
            "SADD multi-a a b c",
            "SINTERCARD 1 multi-a",
            "SINTERCARD 1 multi-a LIMIT 2",
            "SINTERCARD 2 multi-a multi-none",
            "SINTERCARD 1 multi-string",
            "SINTERCARD 0 multi-a",
            "SINTERCARD 1 multi-a LIMIT -1",
        ] {
            run(connection, line, QUEUED);
        }
        let replies = [
            b"*7\r\n", b":3\r\n", b":3\r\n", b":2\r\n", ZERO, WRONG_TYPE, NO_KEYS, LIMIT,
        ];
        exchange(connection, &request(&[b"EXEC"]), &replies.concat());
        run(connection, "MULTI", OK);
        run(connection, "SINTERCARD 1", COUNT);
        run(connection, "EXEC", ABORTED);
    });
}

#[test]
fn whole_numbers_and_texts() {
    on_connection(|connection| {
        add(connection, "whole-a", "-70000 -3 0 7 12 500");
        add(connection, "whole-b", "-70000 0 7 13 500 9000000000 8");
        add(connection, "whole-c", "-3 0 007 12 +7 500 x y");
        check_counts(
            connection,
            &[
                ("2 whole-a whole-b", 4),
                ("2 whole-a whole-b LIMIT 0", 4),
                ("2 whole-a whole-b LIMIT 3", 3),
                ("2 whole-b whole-a LIMIT 9", 4),
                ("2 whole-a whole-c", 4),
                ("2 whole-c whole-b LIMIT 1", 1),
                ("3 whole-a whole-b whole-c", 2),
                ("2 whole-a whole-none", 0),
            ],
        );
    });
}

#[test]
fn limits_with_a_few_shared_members() {
    on_connection(|connection| {
        for start in ["", "member-"] {
            let [all, few] = ["all", "few"].map(|name| format!("shared-{start}{name}"));
            add_numbers(connection, &all, start, 1);
            let others = (2000..4000).map(|number| format!("{start}{number}"));
            let shared = [0, 1, 599, 600, 997, 1198, 1199].map(|n| format!("{start}{n}"));
            let members: Vec<_> = others.chain(shared).collect();
            add(connection, &few, &members.join(" "));
            for (limit, count) in [(1, 1), (6, 6), (7, 7), (8, 7), (100, 7), (0, 7)] {
                let arguments = format!("2 {all} {few} LIMIT {limit}");
                check_counts(connection, &[(&arguments, count)]);
            }
        }
    });
}
