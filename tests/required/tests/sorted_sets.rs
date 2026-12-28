use support::{Connection, MISSING, OK, array, bulk, check, exchange, on_connection, request, run};

const EMPTY: &[u8] = b"*0\r\n";
const NULL: &[u8] = b"_\r\n";
const LARGEST: &str = "9223372036854775807";
const SMALLEST: &str = "-9223372036854775808";
const SCORES: [(&str, &str); 59] = [
    ("0", "0"),
    ("0.0", "0"),
    ("1", "1"),
    ("-1", "-1"),
    ("+1", "1"),
    ("01", "1"),
    ("1.", "1"),
    ("1.0", "1"),
    ("1.50", "1.5"),
    (".5", "0.5"),
    ("-.5", "-0.5"),
    ("0.1", "0.1"),
    ("3.14", "3.14"),
    ("1e3", "1000"),
    ("1E3", "1000"),
    ("1e+3", "1000"),
    ("1e-3", "0.001"),
    ("0.0001", "0.0001"),
    ("1e-5", "0.00001"),
    ("-1e-5", "-0.00001"),
    ("0.000001", "0.000001"),
    ("0.0000015", "1.5e-6"),
    ("0.0000123456789", "1.23456789e-5"),
    ("1e-7", "1e-7"),
    ("1.5e-7", "1.5e-7"),
    ("5e-324", "5e-324"),
    ("2.2250738585072014e-308", "2.2250738585072014e-308"),
    ("0.12345678901234567", "0.12345678901234566"),
    ("0.30000000000000004", "0.30000000000000004"),
    ("0.1000000000000000055", "0.1"),
    ("1.2345678901234567", "1.2345678901234567"),
    ("3.0000000000000004", "3.0000000000000004"),
    ("1234567.891", "1234567.891"),
    ("1000000000.5", "1000000000.5"),
    ("100000.12345678901", "1.00000123456789e+5"),
    ("123456789.12345679", "1.2345678912345679e+8"),
    ("9007199254740993", "9007199254740992"),
    ("12345678901234567", "12345678901234568"),
    ("123456789012345678", "123456789012345680"),
    ("1e17", "100000000000000000"),
    ("1e18", "1000000000000000000"),
    ("4611686018427387904", "4611686018427387904"),
    (LARGEST, "9223372036854776000"),
    (SMALLEST, "-9223372036854776000"),
    ("1e19", "1e+19"),
    ("12345678901234567890", "12345678901234567000"),
    ("99999999999999999999", "1e+20"),
    ("1e20", "1e+20"),
    ("-1e20", "-1e+20"),
    ("1.5e25", "1.5e+25"),
    ("1e300", "1e+300"),
    ("1.7976931348623157e308", "1.7976931348623157e+308"),
    ("inf", "inf"),
    ("+inf", "inf"),
    ("-inf", "-inf"),
    ("INF", "inf"),
    ("-Infinity", "-inf"),
    ("0x10", "16"),
    ("0x1p3", "8"),
];

fn words(text: &str) -> Vec<u8> {
    array(&text.split_whitespace().collect::<Vec<_>>())
}

fn expect_members(connection: &mut Connection, key: &str, members: &str) {
    let line = format!("ZRANGE {key} 0 -1 WITHSCORES");
    run(connection, &line, &words(members));
}

fn check_members(key: &str, members: &str) {
    on_connection(|connection| expect_members(connection, key, members));
}

fn hello_3(connection: &mut Connection) {
    let end = bulk(b"end of hello");
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING", b"end of hello"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
}

#[test]
fn missing_key() {
    check(&[
        ("ZCARD zset-missing", b":0\r\n"),
        ("ZSCORE zset-missing a", MISSING),
        ("ZRANK zset-missing a", MISSING),
        ("ZREM zset-missing a b", b":0\r\n"),
        ("ZRANGE zset-missing 0 -1", EMPTY),
        ("ZRANGE zset-missing 0 -1 REV WITHSCORES", EMPTY),
        ("ZRANGEBYSCORE zset-missing -inf +inf", EMPTY),
        ("ZRANGEBYSCORE zset-missing 0 1 WITHSCORES LIMIT 0 1", EMPTY),
        ("EXISTS zset-missing", b":0\r\n"),
    ]);
}

#[test]
fn missing_member() {
    check(&[
        ("ZADD zset-no-member 1 a", b":1\r\n"),
        ("ZSCORE zset-no-member b", MISSING),
        ("ZRANK zset-no-member b", MISSING),
        ("ZREM zset-no-member b", b":0\r\n"),
        ("ZSCORE zset-no-member A", MISSING),
        ("ZCARD zset-no-member", b":1\r\n"),
    ]);
}

#[test]
fn zadd_adds_and_changes() {
    check(&[
        ("ZADD zset-add 2 b", b":1\r\n"),
        ("ZADD zset-add 1 a 3 c", b":2\r\n"),
        ("ZADD zset-add 1 a", b":0\r\n"),
        ("ZADD zset-add 4 a 5 d", b":1\r\n"),
        ("ZCARD zset-add", b":4\r\n"),
        ("ZSCORE zset-add a", b"$1\r\n4\r\n"),
        ("EXISTS zset-add", b":1\r\n"),
    ]);
    check_members("zset-add", "b 2 c 3 a 4 d 5");
}

#[test]
fn equal_members_in_one_command() {
    check(&[
        ("ZADD zset-equal 1 a 2 a 3 a", b":1\r\n"),
        ("ZSCORE zset-equal a", b"$1\r\n3\r\n"),
        ("ZADD zset-equal-ch CH 1 a 2 a 2 a", b":2\r\n"),
        ("ZADD zset-equal-ch CH 2 a 3 a 2 a", b":2\r\n"),
        ("ZSCORE zset-equal-ch a", b"$1\r\n2\r\n"),
        ("ZADD zset-equal-nx NX 1 a 2 a", b":1\r\n"),
        ("ZSCORE zset-equal-nx a", b"$1\r\n1\r\n"),
        ("ZADD zset-equal-nx GT 5 a 4 a", b":0\r\n"),
        ("ZSCORE zset-equal-nx a", b"$1\r\n5\r\n"),
        ("ZREM zset-equal a a", b":1\r\n"),
    ]);
}

#[test]
fn zadd_with_options() {
    on_connection(|connection| {
        for (number, (options, added, members)) in [
            ("NX", 1, "a 1 b 2 c 3 d 4"),
            ("NX CH", 1, "a 1 b 2 c 3 d 4"),
            ("XX", 0, "a 0 b 2 c 9"),
            ("XX CH", 2, "a 0 b 2 c 9"),
            ("GT", 1, "a 1 b 2 d 4 c 9"),
            ("GT CH", 2, "a 1 b 2 d 4 c 9"),
            ("LT", 1, "a 0 b 2 c 3 d 4"),
            ("LT CH", 2, "a 0 b 2 c 3 d 4"),
            ("XX GT", 0, "a 1 b 2 c 9"),
            ("GT XX CH", 1, "a 1 b 2 c 9"),
            ("XX LT", 0, "a 0 b 2 c 3"),
            ("CH LT XX", 1, "a 0 b 2 c 3"),
            ("CH", 3, "a 0 b 2 d 4 c 9"),
            ("CH CH", 3, "a 0 b 2 d 4 c 9"),
        ]
        .into_iter()
        .enumerate()
        {
            let key = format!("zset-options-{number}");
            run(connection, &format!("ZADD {key} 1 a 2 b 3 c"), b":3\r\n");
            let line = format!("ZADD {key} {options} 0 a 2 b 9 c 4 d");
            run(connection, &line, format!(":{added}\r\n").as_bytes());
            expect_members(connection, &key, members);
        }
    });
}

#[test]
fn zadd_with_incr() {
    check(&[
        ("ZADD zset-incr INCR 5 a", b"$1\r\n5\r\n"),
        ("ZADD zset-incr INCR -2.5 a", b"$3\r\n2.5\r\n"),
        ("ZADD zset-incr NX INCR 1 a", MISSING),
        ("ZADD zset-incr INCR NX 1 b", b"$1\r\n1\r\n"),
        ("ZADD zset-incr XX INCR 1 b", b"$1\r\n2\r\n"),
        ("ZADD zset-incr XX INCR 1 c", MISSING),
        ("ZADD zset-incr GT INCR 1 b", b"$1\r\n3\r\n"),
        ("ZADD zset-incr GT INCR 0 b", MISSING),
        ("ZADD zset-incr GT INCR -1 b", MISSING),
        ("ZADD zset-incr LT INCR -1 b", b"$1\r\n2\r\n"),
        ("ZADD zset-incr LT INCR 1 b", MISSING),
        ("ZADD zset-incr LT INCR 7 d", b"$1\r\n7\r\n"),
        ("ZADD zset-incr GT INCR -7 e", b"$2\r\n-7\r\n"),
        ("ZADD zset-incr CH INCR 1 d", b"$1\r\n8\r\n"),
        ("ZADD zset-incr XX GT CH INCR 1 d", b"$1\r\n9\r\n"),
    ]);
    check_members("zset-incr", "e -7 b 2 a 2.5 d 9");
}

#[test]
fn xx_creates_no_key() {
    check(&[
        ("ZADD zset-xx XX 1 a", b":0\r\n"),
        ("ZADD zset-xx XX CH 1 a 2 b", b":0\r\n"),
        ("ZADD zset-xx XX INCR 1 a", MISSING),
        ("EXISTS zset-xx", b":0\r\n"),
        ("SET zset-xx value NX", OK),
    ]);
}

#[test]
fn zincrby() {
    check(&[
        ("ZINCRBY zset-by 1 a", b"$1\r\n1\r\n"),
        ("ZINCRBY zset-by 2 b", b"$1\r\n2\r\n"),
        ("ZINCRBY zset-by 1.5 a", b"$3\r\n2.5\r\n"),
        ("ZINCRBY zset-by 0 a", b"$3\r\n2.5\r\n"),
        ("ZINCRBY zset-by -1e1 a", b"$4\r\n-7.5\r\n"),
        ("ZINCRBY zset-by 0.1 c", b"$3\r\n0.1\r\n"),
        ("ZINCRBY zset-by 0.2 c", b"$19\r\n0.30000000000000004\r\n"),
        ("ZINCRBY zset-by inf b", b"$3\r\ninf\r\n"),
        ("ZINCRBY zset-by 5 b", b"$3\r\ninf\r\n"),
        ("ZINCRBY zset-by 1e308 d", b"$6\r\n1e+308\r\n"),
        ("ZINCRBY zset-by 1e308 d", b"$3\r\ninf\r\n"),
    ]);
}

#[test]
fn order_by_score_and_bytes() {
    check(&[(
        "ZADD zset-order 1 b 1 a 1 B 1 aa 1 10 1 9 -1 z inf A -inf y 0.5 x 10 w 9 v",
        b":12\r\n",
    )]);
    check_members(
        "zset-order",
        "y -inf z -1 x 0.5 10 1 9 1 B 1 a 1 aa 1 b 1 v 9 w 10 A inf",
    );
    check(&[
        ("ZRANK zset-order 10", b":3\r\n"),
        ("ZRANK zset-order aa", b":7\r\n"),
        ("ZRANGE zset-order 2 5 REV", &words("v b aa a")),
        ("ZRANGEBYSCORE zset-order 1 1", &words("10 9 B a aa b")),
    ]);
}

#[test]
fn scores() {
    on_connection(|connection| {
        for (number, (written, shown)) in SCORES.into_iter().enumerate() {
            let key = format!("zset-score-{number}");
            let reply = bulk(shown.as_bytes());
            for (line, reply) in [
                (format!("ZADD {key} {written} a"), &b":1\r\n"[..]),
                (format!("ZSCORE {key} a"), &reply),
                (format!("ZINCRBY {key} {written} b"), &reply),
                (format!("ZADD {key} INCR {written} c"), &reply),
                (
                    format!("ZRANGEBYSCORE {key} {written} {written}"),
                    &words("a b c"),
                ),
            ] {
                run(connection, &line, reply);
            }
            let members = format!("a {shown} b {shown} c {shown}");
            expect_members(connection, &key, &members);
        }
    });
}

#[test]
fn scores_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        for (number, (written, shown)) in SCORES.into_iter().enumerate() {
            let key = format!("zset-score-hello-{number}");
            let reply = format!(",{shown}\r\n");
            let pair = format!("*1\r\n*2\r\n$1\r\na\r\n{reply}");
            for (line, reply) in [
                (format!("ZINCRBY {key} {written} a"), &reply),
                (format!("ZSCORE {key} a"), &reply),
                (format!("ZRANGE {key} 0 0 WITHSCORES"), &pair),
                (format!("ZADD {key} INCR {written} b"), &reply),
            ] {
                run(connection, &line, reply.as_bytes());
            }
        }
    });
}

#[test]
fn negative_zero() {
    check(&[
        ("ZADD zset-zero -0 b 0 a -0.0 c", b":3\r\n"),
        ("ZSCORE zset-zero b", b"$1\r\n0\r\n"),
        ("ZADD zset-zero CH 0 b", b":0\r\n"),
        ("ZRANGEBYSCORE zset-zero 0 -0", &words("a b c")),
        ("ZRANGEBYSCORE zset-zero (-0 0", EMPTY),
        ("ZINCRBY zset-zero 5 d", b"$1\r\n5\r\n"),
        ("ZINCRBY zset-zero -5 d", b"$1\r\n0\r\n"),
        ("ZINCRBY zset-zero -0 e", b"$2\r\n-0\r\n"),
        ("ZSCORE zset-zero e", b"$1\r\n0\r\n"),
        ("ZINCRBY zset-zero 0 e", b"$1\r\n0\r\n"),
    ]);
    check_members("zset-zero", "a 0 b 0 c 0 d 0 e 0");
}

#[test]
fn replies_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        for (line, reply) in [
            ("ZADD zset-hello 1 a 2.5 b inf c", &b":3\r\n"[..]),
            ("ZSCORE zset-hello c", b",inf\r\n"),
            ("ZSCORE zset-hello none", NULL),
            ("ZSCORE zset-hello-none a", NULL),
            ("ZRANK zset-hello b", b":1\r\n"),
            ("ZRANK zset-hello none", NULL),
            ("ZRANK zset-hello-none a", NULL),
            ("ZADD zset-hello INCR 1 a", b",2\r\n"),
            ("ZADD zset-hello NX INCR 1 a", NULL),
            ("ZADD zset-hello GT INCR -1 a", NULL),
            ("ZADD zset-hello XX INCR 1 none", NULL),
            ("ZINCRBY zset-hello -4 a", b",-2\r\n"),
            ("ZRANGE zset-hello 0 -1", &words("a b c")),
            (
                "ZRANGE zset-hello 0 -1 WITHSCORES",
                b"*3\r\n*2\r\n$1\r\na\r\n,-2\r\n*2\r\n$1\r\nb\r\n,2.5\r\n*2\r\n$1\r\nc\r\n,inf\r\n",
            ),
            (
                "ZRANGE zset-hello 0 1 REV WITHSCORES",
                b"*2\r\n*2\r\n$1\r\nc\r\n,inf\r\n*2\r\n$1\r\nb\r\n,2.5\r\n",
            ),
            (
                "ZRANGEBYSCORE zset-hello -inf inf WITHSCORES LIMIT 1 1",
                b"*1\r\n*2\r\n$1\r\nb\r\n,2.5\r\n",
            ),
            ("ZRANGEBYSCORE zset-hello 0 5", &words("b")),
            ("ZRANGE zset-hello 5 9 WITHSCORES", EMPTY),
            ("ZRANGEBYSCORE zset-hello 8 9 WITHSCORES", EMPTY),
            ("ZRANGE zset-hello-none 0 -1 WITHSCORES", EMPTY),
        ] {
            run(connection, line, reply);
        }
    });
}

#[test]
fn zrange() {
    let everything = format!("{SMALLEST} {LARGEST}");
    let nothing = format!("{LARGEST} {SMALLEST}");
    let after = format!("{LARGEST} {LARGEST}");
    let before = format!("{SMALLEST} {SMALLEST}");
    let from_1 = format!("1 {LARGEST}");
    let to_1 = format!("{SMALLEST} -4");
    check(&[("ZADD zset-range 1 a 2 b 3 c 4 d 5 e", b":5\r\n")]);
    on_connection(|connection| {
        for (range, members, reversed) in [
            ("0 -1", "a b c d e", "e d c b a"),
            ("0 0", "a", "e"),
            ("1 3", "b c d", "d c b"),
            ("4 4", "e", "a"),
            ("-2 -1", "d e", "b a"),
            ("-4 2", "b c", "d c"),
            ("-5 -5", "a", "e"),
            ("0 -6", "", ""),
            ("3 1", "", ""),
            ("-1 -3", "", ""),
            ("0 5", "a b c d e", "e d c b a"),
            ("2 100", "c d e", "c b a"),
            ("-100 1", "a b", "e d"),
            ("5 10", "", ""),
            ("-100 -50", "", ""),
            (&everything, "a b c d e", "e d c b a"),
            (&nothing, "", ""),
            (&after, "", ""),
            (&before, "", ""),
            (&from_1, "b c d e", "d c b a"),
            (&to_1, "a b", "e d"),
        ] {
            let line = format!("ZRANGE zset-range {range}");
            run(connection, &line, &words(members));
            run(connection, &format!("{line} REV"), &words(reversed));
        }
    });
}

#[test]
fn zrange_with_scores() {
    check(&[
        ("ZADD zset-with 1 a 2.5 b 3 c", b":3\r\n"),
        ("ZRANGE zset-with 0 1 WITHSCORES", &words("a 1 b 2.5")),
        ("ZRANGE zset-with 0 1 REV WITHSCORES", &words("c 3 b 2.5")),
        ("ZRANGE zset-with 2 2 WITHSCORES REV", &words("a 1")),
        ("ZRANGE zset-with 0 0 WITHSCORES WITHSCORES", &words("a 1")),
        ("ZRANGE zset-with 3 5 WITHSCORES", EMPTY),
    ]);
}

#[test]
fn zrangebyscore() {
    check(&[(
        "ZADD zset-by-score -inf a 1 b 2 c 2 d 3.5 e inf f",
        b":6\r\n",
    )]);
    on_connection(|connection| {
        for (range, members) in [
            ("-inf +inf", "a b c d e f"),
            ("-inf inf", "a b c d e f"),
            ("-Infinity INF", "a b c d e f"),
            ("(-inf (+inf", "b c d e"),
            ("(-inf inf", "b c d e f"),
            ("-inf -inf", "a"),
            ("inf inf", "f"),
            ("(inf inf", ""),
            ("+inf -inf", ""),
            ("1 2", "b c d"),
            ("(1 2", "c d"),
            ("1 (2", "b"),
            ("(1 (2", ""),
            ("(2 2", ""),
            ("2 2", "c d"),
            ("(1e0 +3.5", "c d e"),
            ("1.5 3.4", "c d"),
            ("2 1", ""),
            ("4 100", ""),
            ("-1e309 1e309", "a b c d e f"),
            ("0x1 0x2", "b c d"),
        ] {
            let line = format!("ZRANGEBYSCORE zset-by-score {range}");
            run(connection, &line, &words(members));
        }
        run(
            connection,
            "ZRANGEBYSCORE zset-by-score 1 inf WITHSCORES",
            &words("b 1 c 2 d 2 e 3.5 f inf"),
        );
    });
}

#[test]
fn zrangebyscore_with_limit() {
    let both = format!("{LARGEST} {LARGEST}");
    let rest = format!("1 {LARGEST}");
    let first = format!("{SMALLEST} {SMALLEST}");
    check(&[("ZADD zset-limit 1 a 2 b 3 c 4 d 5 e", b":5\r\n")]);
    on_connection(|connection| {
        for (limit, members) in [
            ("0 2", "b c"),
            ("1 2", "c d"),
            ("3 5", "e"),
            ("4 1", ""),
            ("1 0", ""),
            ("0 0", ""),
            ("0 -1", "b c d e"),
            ("2 -5", "d e"),
            ("-1 2", ""),
            ("-1 -1", ""),
            ("0 4294967296", "b c d e"),
            ("4294967296 1", ""),
            (&both, ""),
            (&rest, "c d e"),
            (&first, ""),
        ] {
            let line = format!("ZRANGEBYSCORE zset-limit (1 5 LIMIT {limit}");
            run(connection, &line, &words(members));
        }
        for (options, members) in [
            ("WITHSCORES LIMIT 1 2", "b 2 c 3"),
            ("LIMIT 1 2 WITHSCORES", "b 2 c 3"),
            ("LIMIT 5 5 LIMIT 0 1", "a"),
        ] {
            let line = format!("ZRANGEBYSCORE zset-limit 1 5 {options}");
            run(connection, &line, &words(members));
        }
    });
}

#[test]
fn zrank_follows_changes() {
    check(&[
        ("ZADD zset-rank 1 a 2 b 3 c", b":3\r\n"),
        ("ZRANK zset-rank a", b":0\r\n"),
        ("ZRANK zset-rank c", b":2\r\n"),
        ("ZADD zset-rank 5 a", b":0\r\n"),
        ("ZRANK zset-rank a", b":2\r\n"),
        ("ZRANK zset-rank b", b":0\r\n"),
        ("ZREM zset-rank b", b":1\r\n"),
        ("ZRANK zset-rank a", b":1\r\n"),
        ("ZINCRBY zset-rank 3 c", b"$1\r\n6\r\n"),
        ("ZRANK zset-rank a", b":0\r\n"),
    ]);
}

#[test]
fn the_key_goes_with_its_last_member() {
    check(&[
        ("ZADD zset-last 1 a 2 b 3 c", b":3\r\n"),
        ("ZREM zset-last a none b", b":2\r\n"),
        ("ZCARD zset-last", b":1\r\n"),
        ("ZREM zset-last c a", b":1\r\n"),
        ("EXISTS zset-last", b":0\r\n"),
        ("ZCARD zset-last", b":0\r\n"),
        ("SET zset-last value NX", OK),
        ("GET zset-last", b"$5\r\nvalue\r\n"),
    ]);
}

#[test]
fn a_member_moves_past_an_empty_one_with_score_0() {
    check(&[
        ("ZADD past_empty 0  5 a", b":2\r\n"),
        ("ZADD past_empty -1 a", b":0\r\n"),
        ("ZRANGE past_empty 0 -1", &array(&["a", ""])),
        ("ZADD past_empty 1 a", b":0\r\n"),
        ("ZRANGE past_empty 0 -1", &array(&["", "a"])),
    ]);
}

#[test]
fn empty_and_binary_members() {
    let every: Vec<u8> = (0..=255).collect();
    let members: [&[u8]; 5] = [b"", b"\0", &every, b"$-1\r\n", b"\xfe\x80\r\n"];
    on_connection(|connection| {
        for key in [b"", &every[..]] {
            let mut words = vec![b"ZADD", key];
            for member in members.iter().rev() {
                words.extend([b"1", *member]);
            }
            exchange(connection, &request(&words), b":5\r\n");
            let range = request(&[b"ZRANGE", key, b"0", b"-1"]);
            exchange(connection, &range, &array(&members));
            for (rank, member) in members.iter().enumerate() {
                let reply = format!(":{rank}\r\n");
                let zrank = request(&[b"ZRANK", key, member]);
                exchange(connection, &zrank, reply.as_bytes());
                let zscore = request(&[b"ZSCORE", key, member]);
                exchange(connection, &zscore, b"$1\r\n1\r\n");
            }
            let zrem = request(&[b"ZREM", key, b"", &every]);
            exchange(connection, &zrem, b":2\r\n");
        }
    });
}

#[test]
fn members_that_look_like_options() {
    check(&[
        ("ZADD zset-names 1 NX 2 CH 3 01 4 1.0 5 1", b":5\r\n"),
        ("ZADD zset-names NX 9 NX 6 XX", b":1\r\n"),
        ("ZRANK zset-names CH", b":1\r\n"),
    ]);
    check_members("zset-names", "NX 1 CH 2 01 3 1.0 4 1 5 XX 6");
}

#[test]
fn members_of_many_sizes() {
    let sizes = [1, 63, 64, 65, 127, 128, 4095, 4096, 16_384, 70_000];
    let members: Vec<_> = sizes.iter().map(|size| vec![b'm'; *size]).collect();
    on_connection(|connection| {
        for member in members.iter().rev() {
            let zadd = request(&[b"ZADD", b"zset-sizes", b"0.5", member]);
            exchange(connection, &zadd, b":1\r\n");
        }
        let range = request(&[b"ZRANGE", b"zset-sizes", b"0", b"-1"]);
        exchange(connection, &range, &array(&members));
    });
}

#[test]
fn small_letters() {
    check(&[
        ("zadd zset-small nx ch 1 a 2 b", b":2\r\n"),
        ("zadd zset-small xx gt incr 1 a", b"$1\r\n2\r\n"),
        ("zAdd zset-small Lt cH 1 a", b":1\r\n"),
        ("zincrby zset-small 2 b", b"$1\r\n4\r\n"),
        ("zscore zset-small b", b"$1\r\n4\r\n"),
        ("zcard zset-small", b":2\r\n"),
        ("zrank zset-small b", b":1\r\n"),
        ("zrange zset-small 0 -1 rev withscores", &words("b 4 a 1")),
        (
            "zrangebyscore zset-small 0 5 withscores limit 1 1",
            &words("b 4"),
        ),
        ("zrem zset-small a", b":1\r\n"),
    ]);
}

#[test]
fn on_another_connection() {
    check(&[("ZADD zset-shared 1 a 2 b", b":2\r\n")]);
    check_members("zset-shared", "a 1 b 2");
}
