use std::collections::BTreeMap;
use support::{Connection, array, bulk, check, exchange, key, on_connection, request, run};

type Scores = BTreeMap<Vec<u8>, f64>;

const COMMANDS: [&str; 3] = ["ZUNION", "ZINTER", "ZDIFF"];
const EMPTY: &[u8] = b"*0\r\n";
const SIZES: [usize; 5] = [0, 5, 64, 65, 500];

fn words(text: &str) -> Vec<u8> {
    array(&text.split_whitespace().collect::<Vec<_>>())
}

fn number(number: usize) -> Vec<u8> {
    format!(":{number}\r\n").into_bytes()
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

fn numbered(numbers: impl Iterator<Item = usize>, factor: f64) -> Scores {
    numbers
        .map(|number| (key("m", number), (number % 7) as f64 * factor))
        .collect()
}

fn add(connection: &mut Connection, key: &str, scores: &Scores) {
    if scores.is_empty() {
        return;
    }
    let written: Vec<_> = scores.values().map(f64::to_string).collect();
    let mut arguments = vec![b"ZADD", key.as_bytes()];
    for (member, score) in scores.keys().zip(&written) {
        arguments.extend([score.as_bytes(), member]);
    }
    exchange(connection, &request(&arguments), &number(scores.len()));
}

fn aggregate(how: &str, one: f64, other: f64) -> f64 {
    match how {
        "MIN" => one.min(other),
        "MAX" => one.max(other),
        _ => one + other,
    }
}

fn combine(command: &str, how: &str, one: &Scores, other: &Scores) -> Scores {
    let mut result = one.clone();
    match command {
        "ZUNION" => {
            for (member, score) in other {
                result
                    .entry(member.clone())
                    .and_modify(|old| *old = aggregate(how, *old, *score))
                    .or_insert(*score);
            }
        }
        "ZINTER" => {
            result.retain(|member, _| other.contains_key(member));
            for (member, score) in &mut result {
                *score = aggregate(how, *score, other[member]);
            }
        }
        _ => result.retain(|member, _| !other.contains_key(member)),
    }
    result
}

fn in_order(scores: &Scores) -> Vec<(&[u8], String)> {
    let mut sorted: Vec<_> = scores.iter().collect();
    sorted.sort_by(|one, other| one.1.total_cmp(other.1));
    sorted
        .into_iter()
        .map(|(member, score)| (member.as_slice(), score.to_string()))
        .collect()
}

fn members_only(scores: &Scores) -> Vec<u8> {
    let members: Vec<_> = in_order(scores).iter().map(|pair| pair.0).collect();
    array(&members)
}

fn with_scores(scores: &Scores) -> Vec<u8> {
    let sorted = in_order(scores);
    let flat: Vec<_> = sorted
        .iter()
        .flat_map(|(member, score)| [*member, score.as_bytes()])
        .collect();
    array(&flat)
}

fn in_pairs(scores: &Scores) -> Vec<u8> {
    let mut reply = format!("*{}\r\n", scores.len()).into_bytes();
    for (member, score) in in_order(scores) {
        reply.extend(b"*2\r\n");
        reply.extend(bulk(member));
        reply.extend(format!(",{score}\r\n").into_bytes());
    }
    reply
}

fn check_letters(prefix: &str, with_scores: fn(&Scores) -> Vec<u8>, three: bool) {
    let letters = |text: &str| -> Scores {
        text.split_whitespace()
            .map(|pair| {
                let (member, score) = pair.split_once('=').unwrap();
                (member.into(), score.parse().unwrap())
            })
            .collect()
    };
    on_connection(|connection| {
        if three {
            hello_3(connection);
        }
        for (name, scores) in [
            ("a", "a=1 b=2 c=3 d=4"),
            ("b", "b=10 c=20 e=30"),
            ("c", "c=0.5 e=-7 x=2"),
        ] {
            add(connection, &format!("{prefix}-{name}"), &letters(scores));
        }
        run(connection, &format!("SADD {prefix}-s a c z"), b":3\r\n");
        for (line, expected) in [
            ("ZUNION 1 a", "a=1 b=2 c=3 d=4"),
            ("ZINTER 1 a", "a=1 b=2 c=3 d=4"),
            ("ZDIFF 1 a", "a=1 b=2 c=3 d=4"),
            ("ZUNION 2 a b", "a=1 d=4 b=12 c=23 e=30"),
            ("ZINTER 2 a b", "b=12 c=23"),
            ("ZDIFF 2 a b", "a=1 d=4"),
            ("ZDIFF 2 b a", "e=30"),
            ("ZUNION 3 a b c", "a=1 x=2 d=4 b=12 e=23 c=23.5"),
            ("ZINTER 3 a b c", "c=23.5"),
            ("ZDIFF 3 a b c", "a=1 d=4"),
            ("ZDIFF 3 c a b", "x=2"),
            ("ZUNION 2 a a", "a=2 b=4 c=6 d=8"),
            ("ZINTER 2 a a", "a=2 b=4 c=6 d=8"),
            ("ZINTER 3 b b b", "b=30 c=60 e=90"),
            ("ZDIFF 2 a a", ""),
            ("ZDIFF 3 a b a", ""),
            ("ZUNION 1 none", ""),
            ("ZINTER 1 none", ""),
            ("ZDIFF 1 none", ""),
            ("ZUNION 2 none b", "b=10 c=20 e=30"),
            ("ZUNION 2 none none", ""),
            ("ZINTER 2 a none", ""),
            ("ZINTER 2 none a", ""),
            ("ZDIFF 2 a none", "a=1 b=2 c=3 d=4"),
            ("ZDIFF 2 none a", ""),
            ("ZUNION 1 s", "a=1 c=1 z=1"),
            ("ZINTER 1 s", "a=1 c=1 z=1"),
            ("ZDIFF 1 s", "a=1 c=1 z=1"),
            ("ZUNION 2 a s", "a=2 b=2 c=4 d=4 z=1"),
            ("ZINTER 2 s a", "a=2 c=4"),
            ("ZDIFF 2 a s", "b=2 d=4"),
            ("ZDIFF 2 s a", "z=1"),
            ("ZUNION 2 s s", "a=2 c=2 z=2"),
            ("ZUNION 2 a b WEIGHTS 2 0.5", "a=2 d=8 b=9 e=15 c=16"),
            ("ZINTER 2 a b WEIGHTS -1 1", "b=8 c=17"),
            ("ZINTER 2 a s WEIGHTS 1 5", "a=6 c=8"),
            ("ZUNION 1 a WEIGHTS 0", "a=0 b=0 c=0 d=0"),
            ("ZUNION 1 a WEIGHTS 1e1", "a=10 b=20 c=30 d=40"),
            ("ZINTER 2 a a WEIGHTS 1 3", "a=4 b=8 c=12 d=16"),
            ("ZUNION 2 a none WEIGHTS 3 9", "a=3 b=6 c=9 d=12"),
            ("ZUNION 2 b c AGGREGATE MIN", "e=-7 c=0.5 x=2 b=10"),
            ("ZUNION 2 b c AGGREGATE MAX", "x=2 b=10 c=20 e=30"),
            ("ZUNION 2 b c AGGREGATE SUM", "x=2 b=10 c=20.5 e=23"),
            ("ZINTER 2 b c AGGREGATE MIN", "e=-7 c=0.5"),
            ("ZINTER 2 b c AGGREGATE MAX", "c=20 e=30"),
            ("ZINTER 2 b c AGGREGATE SUM", "c=20.5 e=23"),
            ("ZINTER 2 a s AGGREGATE MIN", "a=1 c=1"),
            ("ZINTER 2 b c WEIGHTS 1 -10 AGGREGATE MAX", "c=20 e=70"),
            ("ZINTER 2 b c AGGREGATE MIN WEIGHTS 1 -10", "c=-5 e=30"),
            ("ZUNION 1 a WEIGHTS 2 WEIGHTS 3", "a=3 b=6 c=9 d=12"),
            ("ZINTER 2 b c AGGREGATE MIN AGGREGATE MAX", "c=20 e=30"),
        ] {
            let mut parts: Vec<_> = line.split(' ').map(String::from).collect();
            let keys: usize = parts[1].parse().unwrap();
            for name in &mut parts[2..2 + keys] {
                *name = format!("{prefix}-{name}");
            }
            let expected = letters(expected);
            let line = parts.join(" ");
            run(connection, &line, &members_only(&expected));
            let line = format!("{line} WITHSCORES");
            run(connection, &line, &with_scores(&expected));
        }
        run(connection, &format!("EXISTS {prefix}-none"), b":0\r\n");
    });
}

#[test]
fn letters_in_resp2() {
    check_letters("zalgebra-two", with_scores, false);
}

#[test]
fn letters_after_hello_3() {
    check_letters("zalgebra-three", in_pairs, true);
}

#[test]
fn small_and_large_mixed() {
    on_connection(|connection| {
        let mut sets = Vec::new();
        for (index, size) in SIZES.into_iter().enumerate() {
            sets.push(numbered(0..size, 1.0));
            sets.push(numbered((size / 2..size * 2).step_by(index + 1), 0.5));
        }
        for (index, set) in sets.iter().enumerate() {
            add(connection, &format!("zmixed-{index}"), set);
        }
        for command in COMMANDS {
            for (a, one) in sets.iter().enumerate() {
                for (b, other) in sets.iter().enumerate() {
                    let c = (a + b) % sets.len();
                    let line = format!("{command} 2 zmixed-{a} zmixed-{b} WITHSCORES");
                    let result = combine(command, "SUM", one, other);
                    run(connection, &line, &with_scores(&result));
                    let hows = if command == "ZDIFF" {
                        &[""][..]
                    } else {
                        &["SUM", "MIN", "MAX"]
                    };
                    for how in hows {
                        let result = combine(command, how, one, other);
                        let result = combine(command, how, &result, &sets[c]);
                        let mut line =
                            format!("{command} 3 zmixed-{a} zmixed-{b} zmixed-{c} WITHSCORES");
                        if !how.is_empty() {
                            line += &format!(" AGGREGATE {how}");
                        }
                        run(connection, &line, &with_scores(&result));
                    }
                }
            }
        }
        for (index, set) in sets.iter().enumerate() {
            let line = format!("ZRANGE zmixed-{index} 0 -1 WITHSCORES");
            run(connection, &line, &with_scores(set));
        }
    });
}

#[test]
fn plain_sets_of_each_size() {
    on_connection(|connection| {
        for size in [5, 64, 65, 500] {
            let plain = numbered(0..size, 0.0);
            let ones: Scores = plain.keys().map(|member| (member.clone(), 1.0)).collect();
            let sorted = numbered(size / 2..size * 2, 1.0);
            let mut arguments = vec![&b"SADD"[..], b"zplain"];
            arguments.extend(plain.keys().map(Vec::as_slice));
            exchange(connection, &request(&arguments), &number(size));
            add(connection, "zplain-sorted", &sorted);
            for command in COMMANDS {
                for (keys, one, other) in [
                    ("zplain zplain-sorted", &ones, &sorted),
                    ("zplain-sorted zplain", &sorted, &ones),
                    ("zplain zplain", &ones, &ones),
                ] {
                    let result = combine(command, "SUM", one, other);
                    let line = format!("{command} 2 {keys} WITHSCORES");
                    run(connection, &line, &with_scores(&result));
                }
            }
            run(connection, "DEL zplain zplain-sorted", b":2\r\n");
        }
    });
}

#[test]
fn numbers_as_members_of_plain_sets() {
    check(&[
        ("SADD zdigits-plain 1 2 3 10", b":4\r\n"),
        ("ZADD zdigits 5 10 6 2 7 x", b":3\r\n"),
        (
            "ZINTER 2 zdigits zdigits-plain WITHSCORES",
            &words("10 6 2 7"),
        ),
        ("ZDIFF 2 zdigits-plain zdigits", &words("1 3")),
        (
            "ZUNION 2 zdigits-plain zdigits WITHSCORES",
            &words("1 1 3 1 10 6 2 7 x 7"),
        ),
    ]);
}

#[test]
fn infinities() {
    check(&[
        ("ZADD zinf-a inf p -inf q 1 r inf s", b":4\r\n"),
        ("ZADD zinf-b -inf p inf q 0 r inf s", b":4\r\n"),
        (
            "ZUNION 2 zinf-a zinf-b WITHSCORES",
            &words("p 0 q 0 r 1 s inf"),
        ),
        (
            "ZINTER 2 zinf-a zinf-b WITHSCORES",
            &words("p 0 q 0 r 1 s inf"),
        ),
        (
            "ZDIFF 2 zinf-a zinf-none WITHSCORES",
            &words("q -inf r 1 p inf s inf"),
        ),
        (
            "ZINTER 2 zinf-a zinf-b AGGREGATE MIN WITHSCORES",
            &words("p -inf q -inf r 0 s inf"),
        ),
        (
            "ZINTER 2 zinf-a zinf-b AGGREGATE MAX WITHSCORES",
            &words("r 1 p inf q inf s inf"),
        ),
        (
            "ZUNION 1 zinf-a WEIGHTS 0 WITHSCORES",
            &words("p 0 q 0 r 0 s 0"),
        ),
        (
            "ZUNION 1 zinf-a WEIGHTS -1 WITHSCORES",
            &words("p -inf s -inf r -1 q inf"),
        ),
        (
            "ZUNION 1 zinf-a WEIGHTS inf WITHSCORES",
            &words("q -inf p inf r inf s inf"),
        ),
        (
            "ZUNION 1 zinf-a WEIGHTS -inf WITHSCORES",
            &words("p -inf r -inf s -inf q inf"),
        ),
        (
            "ZUNION 1 zinf-b WEIGHTS +inf WITHSCORES",
            &words("p -inf r 0 q inf s inf"),
        ),
    ]);
}

#[test]
fn smallest_source_is_added_first() {
    on_connection(|connection| {
        run(connection, "ZADD zfirst-three inf x 1 p 1 q", b":3\r\n");
        run(connection, "ZADD zfirst-two -inf x 1 p", b":2\r\n");
        run(connection, "ZADD zfirst-one 5 x", b":1\r\n");
        for order in ["one two three", "three two one", "two three one"] {
            let keys = format!(" {order}").replace(' ', " zfirst-");
            let line = format!("ZINTER 3{keys} WITHSCORES");
            run(connection, &line, &words("x 0"));
            let line = format!("ZUNION 3{keys} WITHSCORES");
            run(connection, &line, &words("x 0 q 1 p 2"));
        }
    });
}

#[test]
fn equal_scores_are_ordered_by_member() {
    check(&[
        ("ZADD zequal-a 1 b 1 a 1 B 1 aa 0 z", b":5\r\n"),
        ("ZADD zequal-b 0 b 0 10 0 9 1 z 1 A", b":5\r\n"),
        (
            "ZUNION 2 zequal-a zequal-b WITHSCORES",
            &words("10 0 9 0 A 1 B 1 a 1 aa 1 b 1 z 1"),
        ),
        ("ZINTER 2 zequal-b zequal-a", &words("b z")),
        ("ZDIFF 2 zequal-a zequal-b", &words("B a aa")),
        (
            "ZUNION 1 zequal-a WEIGHTS 0 WITHSCORES",
            &words("B 0 a 0 aa 0 b 0 z 0"),
        ),
    ]);
}

#[test]
fn binary_and_empty_names_and_members() {
    let every: Vec<u8> = (0..=255).collect();
    on_connection(|connection| {
        let add = request(&[b"ZADD", &every, b"1", b"", b"2", &every, b"3", b"\r\n"]);
        exchange(connection, &add, b":3\r\n");
        let add = request(&[b"ZADD", b"", b"1", b"", b"5", b"\r\n"]);
        exchange(connection, &add, b":2\r\n");
        let inter = request(&[b"ZINTER", b"2", b"", &every, b"WITHSCORES"]);
        exchange(connection, &inter, &array(&["", "2", "\r\n", "8"]));
        let diff = request(&[b"ZDIFF", b"2", &every, b""]);
        exchange(connection, &diff, &array(&[&every]));
        let card = request(&[b"ZINTERCARD", b"2", b"", &every]);
        exchange(connection, &card, b":2\r\n");
    });
}

#[test]
fn keys_named_like_options() {
    check(&[
        ("ZADD WEIGHTS 1 a 2 b", b":2\r\n"),
        ("ZADD WITHSCORES 3 b", b":1\r\n"),
        ("ZADD LIMIT 4 b", b":1\r\n"),
        ("ZUNION 2 WEIGHTS WITHSCORES", &words("a b")),
        (
            "ZINTER 2 WEIGHTS WITHSCORES WEIGHTS 1 2 WITHSCORES",
            &words("b 8"),
        ),
        ("ZINTERCARD 2 LIMIT WEIGHTS LIMIT 5", b":1\r\n"),
    ]);
}

#[test]
fn small_letters() {
    check(&[
        ("ZADD zlower-a 1 a 2 b", b":2\r\n"),
        ("ZADD zlower-b 3 b", b":1\r\n"),
        (
            "zunion 2 zlower-a zlower-b weights 1 2 aggregate max withscores",
            &words("a 1 b 6"),
        ),
        (
            "zInter 2 zlower-a zlower-b Aggregate Min WithScores",
            &words("b 2"),
        ),
        ("zdiff 2 zlower-a zlower-b withscores", &words("a 1")),
        ("zintercard 2 zlower-a zlower-b limit 1", b":1\r\n"),
    ]);
}

#[test]
fn hundreds_of_keys() {
    on_connection(|connection| {
        let names: Vec<_> = (0..300).map(|number| format!("zmany-{number}")).collect();
        for (number, name) in names.iter().enumerate() {
            let line = format!("ZADD {name} 1 all 5 own-{number:03}");
            run(connection, &line, b":2\r\n");
        }
        let all = names.join(" ");
        let line = format!("ZINTER 300 {all} WITHSCORES");
        run(connection, &line, &words("all 300"));
        let line = format!("ZDIFF 300 {all} WITHSCORES");
        run(connection, &line, &words("own-000 5"));
        run(connection, &format!("ZINTERCARD 300 {all}"), b":1\r\n");
        let mut union: Vec<_> = (0..300).map(|number| format!("own-{number:03}")).collect();
        union.push("all".into());
        run(connection, &format!("ZUNION 300 {all}"), &array(&union));
    });
}

#[test]
fn counts_of_intersections() {
    on_connection(|connection| {
        for size in [5, 64, 65, 500] {
            let half = size / 2;
            add(connection, "zcard-a", &numbered(0..size, 1.0));
            add(connection, "zcard-b", &numbered(half..size * 2, 1.0));
            let plain: Vec<_> = (0..half).map(|number| key("m", number)).collect();
            let mut arguments = vec![&b"SADD"[..], b"zcard-s"];
            arguments.extend(plain.iter().map(Vec::as_slice));
            exchange(connection, &request(&arguments), &number(half));
            for (keys, count) in [
                ("1 zcard-a", size),
                ("2 zcard-a zcard-a", size),
                ("2 zcard-a zcard-b", size - half),
                ("2 zcard-b zcard-a", size - half),
                ("3 zcard-a zcard-b zcard-a", size - half),
                ("2 zcard-a zcard-s", half),
                ("1 zcard-s", half),
                ("2 zcard-b zcard-s", 0),
                ("2 zcard-a zcard-none", 0),
                ("2 zcard-none zcard-a", 0),
                ("1 zcard-none", 0),
            ] {
                let line = format!("ZINTERCARD {keys}");
                run(connection, &line, &number(count));
                run(connection, &format!("{line} LIMIT 0"), &number(count));
                for limit in [1, 2, half, size, 1_000_000] {
                    let line = format!("{line} LIMIT {limit}");
                    run(connection, &line, &number(count.min(limit)));
                }
            }
            let line = "ZINTERCARD 1 zcard-a LIMIT 1 LIMIT 3";
            run(connection, line, b":3\r\n");
            run(connection, "DEL zcard-a zcard-b zcard-s", b":3\r\n");
        }
    });
}

#[test]
fn counts_after_hello_3() {
    on_connection(|connection| {
        hello_3(connection);
        run(connection, "ZADD zcard-hello 1 a 2 b", b":2\r\n");
        run(connection, "ZINTERCARD 1 zcard-hello", b":2\r\n");
        run(connection, "ZINTERCARD 1 zcard-hello-none", b":0\r\n");
        run(connection, "ZUNION 1 zcard-hello-none WITHSCORES", EMPTY);
    });
}
