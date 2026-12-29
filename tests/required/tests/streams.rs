use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use support::{
    Connection, MISSING, OK, array, bulk, check, exchange, expect_seconds_left, on_connection,
    on_connections, request, run,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const TWO: &[u8] = b":2\r\n";
const THREE: &[u8] = b":3\r\n";
const EMPTY: &[u8] = b"*0\r\n";
const NOTHING: &[u8] = b"*-1\r\n";
const NULL: &[u8] = b"_\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const PONG: &[u8] = b"*1\r\n+PONG\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NOT_AN_INTEGER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const NO_KEY: &[u8] = b"-ERR no such key\r\n";
const INVALID_ID: &[u8] = b"-ERR Invalid stream ID specified as stream command argument\r\n";
const TOO_SMALL: &[u8] =
    b"-ERR The ID specified in XADD is equal or smaller than the target stream top item\r\n";
const ZERO_ID: &[u8] = b"-ERR The ID specified in XADD must be greater than 0-0\r\n";
const EXHAUSTED: &[u8] =
    b"-ERR The stream has exhausted the last possible ID, unable to add more items\r\n";
const TWO_LIMITS: &[u8] =
    b"-ERR syntax error, MAXLEN and MINID options at the same time are not compatible\r\n";
const LIMIT_WITHOUT_ABOUT: &[u8] =
    b"-ERR syntax error, LIMIT cannot be used without the special ~ option\r\n";
const LIMIT_ALONE: &[u8] =
    b"-ERR syntax error, LIMIT cannot be used without specifying a trimming strategy\r\n";
const NEGATIVE_LENGTH: &[u8] = b"-ERR The MAXLEN argument must be >= 0.\r\n";
const NEGATIVE_LIMIT: &[u8] = b"-ERR The LIMIT argument must be >= 0.\r\n";
const UNBALANCED: &[u8] = b"-ERR Unbalanced 'xread' list of streams: \
    for each stream key an ID or '$' must be specified.\r\n";
const SET_TOO_SMALL: &[u8] =
    b"-ERR The ID specified in XSETID is smaller than the target stream top item\r\n";
const INFO_WORDS: &[u8] =
    b"-ERR unknown subcommand or wrong number of arguments for 'STREAM'. Try XINFO HELP.\r\n";
const LAST: &str = "18446744073709551615";
const MANY: usize = 2000;

fn entry(text: &str) -> Vec<u8> {
    let words: Vec<_> = text.split(' ').collect();
    [
        b"*2\r\n",
        &bulk(words[0].as_bytes())[..],
        &array(&words[1..]),
    ]
    .concat()
}

fn entries(texts: &[&str]) -> Vec<u8> {
    let mut reply = format!("*{}\r\n", texts.len()).into_bytes();
    for text in texts {
        reply.extend(entry(text));
    }
    reply
}

fn streams(streams: &[(&str, &[&str])]) -> Vec<u8> {
    let mut reply = format!("*{}\r\n", streams.len()).into_bytes();
    for (key, texts) in streams {
        reply.extend([b"*2\r\n", &bulk(key.as_bytes())[..], &entries(texts)].concat());
    }
    reply
}

fn add(connection: &mut Connection, key: &str, ids: &[&str]) {
    for id in ids {
        let line = format!("XADD {key} {id} f v");
        run(connection, &line, &bulk(id.as_bytes()));
    }
}

fn wrong_words(command: &str) -> Vec<u8> {
    format!("-ERR wrong number of arguments for '{command}' command\r\n").into_bytes()
}

fn receive(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    connection.send(&request(&[b"PING", b"end of reply"]));
    let end = bulk(b"end of reply");
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
    reply.truncate(reply.len() - end.len());
    String::from_utf8(reply).unwrap()
}

fn number(connection: &mut Connection, line: &str) -> usize {
    let reply = receive(connection, line);
    reply.trim_start_matches(':').trim_end().parse().unwrap()
}

fn wait(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    connection.expect_nothing_more();
}

fn with_another(exchanges: impl FnOnce(&mut Connection, &mut Connection)) {
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        exchanges(waiting, other);
    });
}

fn expect_information(
    connection: &mut Connection,
    line: &str,
    start: &str,
    [length, last, deleted, added, first]: [&str; 5],
    rest: &[(&str, &[u8])],
) {
    let reply = receive(connection, line);
    let mut lines: Vec<_> = reply.split("\r\n").collect();
    for name in ["radix-tree-nodes", "radix-tree-keys"] {
        let place = lines.iter().position(|line| *line == name).unwrap();
        assert!(lines[place + 1].starts_with(':'), "{reply:?}");
        lines.drain(place - 1..place + 2);
    }
    let mut expected = format!("{start}\r\n").into_bytes();
    let length = format!(":{length}\r\n");
    let added = format!(":{added}\r\n");
    let fields = [
        ("length", length.into_bytes()),
        ("last-generated-id", bulk(last.as_bytes())),
        ("max-deleted-entry-id", bulk(deleted.as_bytes())),
        ("entries-added", added.into_bytes()),
        ("recorded-first-entry-id", bulk(first.as_bytes())),
    ];
    for (name, value) in fields {
        expected.extend([bulk(name.as_bytes()), value].concat());
    }
    for (name, value) in rest {
        expected.extend([&bulk(name.as_bytes())[..], value].concat());
    }
    assert_eq!(lines.join("\r\n"), String::from_utf8(expected).unwrap());
}

#[test]
fn whole_ids() {
    check(&[
        ("XADD whole 5-1 f v", &bulk(b"5-1")),
        ("XADD whole 5-1 f v", TOO_SMALL),
        ("XADD whole 4-9 f v", TOO_SMALL),
        ("XADD whole 5 f v", TOO_SMALL),
        ("XADD whole 0-0 f v", ZERO_ID),
        ("XADD whole-new 0-0 f v", ZERO_ID),
        ("XADD whole-new 0 f v", ZERO_ID),
        ("EXISTS whole-new", ZERO),
        ("XADD whole 7 f v g w", &bulk(b"7-0")),
        ("xadd whole 007-010 f v", &bulk(b"7-10")),
        ("XLEN whole", THREE),
        (
            "XRANGE whole - +",
            &entries(&["5-1 f v", "7-0 f v g w", "7-10 f v"]),
        ),
        ("XLEN whole-new", ZERO),
    ]);
    on_connection(|connection| {
        let after = format!("{LAST}0-1");
        for id in ["-1", "x", "1-x", "1-2-3", "*-1", "-", "+", "$", &after] {
            println!("{id}");
            run(connection, &format!("XADD whole {id} f v"), INVALID_ID);
        }
    });
}

#[test]
fn ids_in_part_and_last_possible_ids() {
    check(&[
        ("XADD part 0-* f v", &bulk(b"0-1")),
        ("XADD part 5-* f v", &bulk(b"5-0")),
        ("XADD part 5-* f v", &bulk(b"5-1")),
        ("XADD part 4-* f v", TOO_SMALL),
        ("XADD part 5-7 f v", &bulk(b"5-7")),
        ("XADD part 5-* f v", &bulk(b"5-8")),
        ("XADD part 6-* f v", &bulk(b"6-0")),
        ("XLEN part", b":6\r\n"),
    ]);
    on_connection(|connection| {
        add(connection, "possible", &[&format!("5-{LAST}")]);
        run(connection, "XADD possible 5-* f v", TOO_SMALL);
        add(connection, "possible", &["6-0", &format!("{LAST}-{LAST}")]);
        for id in ["*", "7-1", &format!("{LAST}-*")] {
            run(connection, &format!("XADD possible {id} f v"), EXHAUSTED);
        }
        run(connection, "XLEN possible", THREE);
    });
}

#[test]
fn ids_by_the_server() {
    fn now() -> u128 {
        let time = SystemTime::now().duration_since(UNIX_EPOCH);
        time.unwrap().as_millis()
    }
    on_connection(|connection| {
        let mut last = (0, 0);
        for _ in 0..20 {
            let before = now();
            let reply = receive(connection, "XADD server * f v");
            let id = reply.lines().nth(1).unwrap();
            let (time, sequence) = id.split_once('-').unwrap();
            let id: (u128, u64) = (time.parse().unwrap(), sequence.parse().unwrap());
            assert!((before - 1..=now() + 1).contains(&id.0), "{id:?}");
            assert!(id > last, "{id:?} after {last:?}");
            last = id;
        }
        run(connection, "XLEN server", b":20\r\n");
        add(connection, "server-later", &["99999999999999-7"]);
        let next = bulk(b"99999999999999-8");
        run(connection, "XADD server-later * f v", &next);
    });
}

#[test]
fn no_new_stream() {
    check(&[
        ("XADD unmade NOMKSTREAM * f v", MISSING),
        ("XADD unmade nomkstream maxlen = 2 1 f v", MISSING),
        ("XADD unmade MAXLEN 2 NOMKSTREAM 1 f v", MISSING),
        ("EXISTS unmade", ZERO),
        ("XADD unmade 1 f v", &bulk(b"1-0")),
        ("XADD unmade NOMKSTREAM 2 f v", &bulk(b"2-0")),
        ("XLEN unmade", TWO),
    ]);
}

#[test]
fn additions_that_trim() {
    on_connection(|connection| {
        add(connection, "cut", &["1-0", "2-0", "3-0"]);
        for (line, reply) in [
            ("XADD cut MAXLEN 3 4 f v", bulk(b"4-0")),
            ("XRANGE cut - 2", entries(&["2-0 f v"])),
            ("XADD cut MAXLEN = 2 5 f v", bulk(b"5-0")),
            ("XRANGE cut - +", entries(&["4-0 f v", "5-0 f v"])),
            ("XADD cut MINID 5 6 f v", bulk(b"6-0")),
            ("XADD cut MINID = 5-1 7 f v", bulk(b"7-0")),
            ("XRANGE cut - +", entries(&["6-0 f v", "7-0 f v"])),
            ("XADD cut MINID 9 8 f v", bulk(b"8-0")),
            ("XLEN cut", ZERO.into()),
            ("XADD cut MAXLEN 0 9 f v", bulk(b"9-0")),
            ("XLEN cut", ZERO.into()),
            ("EXISTS cut", ONE.into()),
            ("XADD cut 9 f v", TOO_SMALL.into()),
        ] {
            run(connection, line, &reply);
        }
    });
}

#[test]
fn exact_trims() {
    on_connection(|connection| {
        add(connection, "trim", &["1-0", "2-0", "3-0", "4-0", "4-1"]);
        for (line, reply) in [
            ("XTRIM trim MAXLEN 9", ZERO),
            ("XTRIM trim MAXLEN 4", ONE),
            ("XTRIM trim maxlen = 4", ZERO),
            ("XTRIM trim MINID 3", ONE),
            ("XTRIM trim MINID = 4-1", TWO),
            ("XRANGE trim - +", &entries(&["4-1 f v"])),
            ("XTRIM trim MAXLEN 0", ONE),
            ("EXISTS trim", ONE),
            ("XADD trim 4-1 f v", TOO_SMALL),
            ("XTRIM trim-none MAXLEN 0", ZERO),
            ("EXISTS trim-none", ZERO),
        ] {
            run(connection, line, reply);
        }
    });
}

#[test]
fn trims_that_may_keep_more() {
    on_connection(|connection| {
        let mut requests = Vec::new();
        let mut replies = Vec::new();
        for number in 1..=MANY {
            let id = format!("{number}-0");
            requests.extend(request(&[b"XADD", b"about", id.as_bytes(), b"f", b"v"]));
            replies.extend(bulk(id.as_bytes()));
        }
        exchange(connection, &requests, &replies);
        let mut length = MANY;
        for (line, least, most) in [
            ("XTRIM about MAXLEN ~ 1850", 1850, MANY),
            ("XTRIM about MAXLEN ~ 100 LIMIT 250", 100, 250),
            ("XTRIM about MAXLEN ~ 100 LIMIT 1", 100, 1),
            ("XTRIM about MINID ~ 1050 LIMIT 300", 951, 300),
            ("XTRIM about MINID ~ 1050", 951, MANY),
            ("XTRIM about MAXLEN ~ 500 LIMIT 0", 500, MANY),
        ] {
            let removed = number(connection, line);
            println!("{line}: {removed}");
            assert!(removed <= most && length - removed >= least.min(length));
            length -= removed;
            assert_eq!(number(connection, "XLEN about"), length);
            let first = format!("{}-0 f v", MANY - length + 1);
            run(connection, "XRANGE about - + COUNT 1", &entries(&[&first]));
        }
        run(
            connection,
            "XADD about MAXLEN ~ 400 LIMIT 100 3000 f v",
            &bulk(b"3000-0"),
        );
        let now = number(connection, "XLEN about");
        assert!((length + 1).saturating_sub(100) <= now && now <= length + 1);
        run(
            connection,
            "XADD about MINID ~ 1 3001 f v",
            &bulk(b"3001-0"),
        );
        run(
            connection,
            "XLEN about",
            format!(":{}\r\n", now + 1).as_bytes(),
        );
    });
}

#[test]
fn ranges() {
    let [a, b, c, d] = ["5-1 f v", "5-2 f v", "7-0 f v", "7-3 f v"];
    let cases: [(&str, &str, &[&str]); 13] = [
        ("-", "+", &[a, b, c, d]),
        ("5", "5", &[a, b]),
        ("5-1", "5-1", &[a]),
        ("5-2", "7", &[b, c, d]),
        ("(5-1", "+", &[b, c, d]),
        ("(5", "6", &[a, b]),
        ("-", "(7", &[a, b, c, d]),
        ("-", "(7-0", &[a, b]),
        ("(5-1", "(7-3", &[b, c]),
        ("(5-1", "(5-2", &[]),
        ("6", "6-9", &[]),
        ("8", "+", &[]),
        ("+", "-", &[]),
    ];
    on_connection(|connection| {
        add(connection, "range", &["5-1", "5-2", "7-0", "7-3"]);
        for (start, end, found) in cases {
            let line = format!("XRANGE range {start} {end}");
            println!("{line}");
            run(connection, &line, &entries(found));
            let found: Vec<_> = found.iter().rev().copied().collect();
            let line = format!("XREVRANGE range {end} {start}");
            run(connection, &line, &entries(&found));
        }
        run(connection, "XRANGE range-none - +", EMPTY);
        run(connection, "XREVRANGE range-none + -", EMPTY);
    });
}

#[test]
fn ranges_with_a_count() {
    on_connection(|connection| {
        add(connection, "count", &["1-0", "2-0", "3-0"]);
        let [a, b, c] = ["1-0 f v", "2-0 f v", "3-0 f v"];
        for (line, reply) in [
            ("XRANGE count - + COUNT 2", &entries(&[a, b])[..]),
            ("XRANGE count (1 + count 1", &entries(&[b])),
            ("XRANGE count - + COUNT 9", &entries(&[a, b, c])),
            ("XREVRANGE count + - COUNT 2", &entries(&[c, b])),
            ("XREVRANGE count (3-0 - COUNT 1", &entries(&[b])),
            ("XRANGE count - + COUNT 1 COUNT 2", &entries(&[a, b])),
            ("XRANGE count - + COUNT 0", NOTHING),
            ("XREVRANGE count + - COUNT -1", NOTHING),
            ("XRANGE count-none - + COUNT 0", EMPTY),
        ] {
            run(connection, line, reply);
        }
    });
}

#[test]
fn errors_of_ranges() {
    let last = format!("XRANGE bad ({LAST}-{LAST} +");
    check(&[
        ("SET bad v", OK),
        ("XRANGE bad x +", INVALID_ID),
        ("XRANGE bad - x COUNT y", INVALID_ID),
        ("XRANGE bad (- +", INVALID_ID),
        ("XRANGE bad - (+", INVALID_ID),
        ("XREVRANGE bad ( -", INVALID_ID),
        ("XRANGE bad $ +", INVALID_ID),
        (&last, b"-ERR invalid start ID for the interval\r\n"),
        (
            "XRANGE bad - (0-0",
            b"-ERR invalid end ID for the interval\r\n",
        ),
        ("XRANGE bad - + COUNT x", NOT_AN_INTEGER),
        ("XRANGE bad - + COUNT", SYNTAX),
        ("XRANGE bad - + LIMIT 2", SYNTAX),
        ("XRANGE bad - +", WRONG_TYPE),
        ("XREVRANGE bad + - COUNT 0", WRONG_TYPE),
    ]);
}

#[test]
fn reads_of_several_streams() {
    on_connection(|connection| {
        add(connection, "read-a", &["1-0", "2-0", "3-0"]);
        add(connection, "read-b", &["5-0"]);
        let [a, b, c, d] = ["1-0 f v", "2-0 f v", "3-0 f v", "5-0 f v"];
        for (line, reply) in [
            (
                "XREAD STREAMS read-a read-b 0 0",
                &streams(&[("read-a", &[a, b, c]), ("read-b", &[d])])[..],
            ),
            (
                "xread count 1 streams read-b read-none read-a 0 0 1-0",
                &streams(&[("read-b", &[d]), ("read-a", &[b])]),
            ),
            (
                "XREAD COUNT 0 STREAMS read-a read-b 1-5 5",
                &streams(&[("read-a", &[b, c])]),
            ),
            (
                "XREAD COUNT -1 STREAMS read-a read-a 1 2",
                &streams(&[("read-a", &[b, c]), ("read-a", &[c])]),
            ),
            (
                "XREAD BLOCK 0 STREAMS read-a read-b 2 $",
                &streams(&[("read-a", &[c])]),
            ),
            ("XREAD STREAMS read-a read-b 3 5", NOTHING),
            ("XREAD STREAMS read-none 0", NOTHING),
        ] {
            run(connection, line, reply);
        }
    });
}

#[test]
fn reads_at_the_end() {
    on_connection(|connection| {
        add(connection, "end-a", &["1-0", "2-0"]);
        add(connection, "end-b", &["5-0"]);
        let last = streams(&[("end-a", &["2-0 f v"]), ("end-b", &["5-0 f v"])]);
        for (line, reply) in [
            ("XREAD STREAMS end-a end-b $ $", NOTHING),
            ("XREAD STREAMS end-a end-b + +", &last),
            ("XREAD COUNT 9 STREAMS end-a end-none end-b + + +", &last),
            ("XREAD BLOCK 0 STREAMS end-a end-b + +", &last),
            ("XREAD STREAMS end-none +", NOTHING),
            ("XDEL end-a 2", ONE),
            ("XREAD STREAMS end-a +", NOTHING),
            ("XTRIM end-a MAXLEN 0", ONE),
            ("XREAD STREAMS end-a +", NOTHING),
        ] {
            run(connection, line, reply);
        }
    });
}

#[test]
fn errors_of_reads() {
    check(&[
        ("SET read-string v", OK),
        ("XREAD STREAMS read-bad x", INVALID_ID),
        ("XREAD STREAMS read-bad -", INVALID_ID),
        ("XREAD STREAMS read-bad (1", INVALID_ID),
        ("XREAD STREAMS read-bad *", INVALID_ID),
        ("XREAD STREAMS a b 0", UNBALANCED),
        ("XREAD COUNT 1 BLOCK 10", SYNTAX),
        ("XREAD COUNT x STREAMS a x", NOT_AN_INTEGER),
        (
            "XREAD BLOCK -1 COUNT x STREAMS a x",
            b"-ERR timeout is negative\r\n",
        ),
        (
            "XREAD BLOCK 1.5 STREAMS a $",
            b"-ERR timeout is not an integer or out of range\r\n",
        ),
        (
            "XREAD BLOCK 9223372036854775807 STREAMS a $",
            b"-ERR timeout is out of range\r\n",
        ),
        ("XREAD STREAMS read-string x", WRONG_TYPE),
        ("XREAD STREAMS read-bad read-string x 0", INVALID_ID),
        ("XREAD STREAMS read-string read-bad 0 x", WRONG_TYPE),
        ("XREAD BLOCK 0 STREAMS read-bad read-string $ $", WRONG_TYPE),
    ]);
}

#[test]
fn an_addition_wakes_waiting_clients() {
    on_connections(3, |connections| {
        let [first, second, other] = connections else {
            unreachable!()
        };
        wait(first, "XREAD BLOCK 0 STREAMS wake-a wake-b $ $");
        wait(second, "XREAD COUNT 1 BLOCK 60000 STREAMS wake-b 0");
        for (line, reply) in [
            ("MULTI", OK),
            ("XADD wake-b 1 f v", QUEUED),
            ("XADD wake-b 2 g w", QUEUED),
            ("EXEC", &array(&["1-0", "2-0"])),
        ] {
            run(other, line, reply);
        }
        first.expect_reply(&streams(&[("wake-b", &["1-0 f v", "2-0 g w"])]));
        second.expect_reply(&streams(&[("wake-b", &["1-0 f v"])]));
        run(other, "XLEN wake-b", TWO);
        wait(first, "XREAD BLOCK 0 STREAMS wake-c +");
        add(other, "wake-c", &["1-5"]);
        first.expect_reply(&streams(&[("wake-c", &["1-5 f v"])]));
    });
}

#[test]
fn other_changes_and_waiting_clients() {
    with_another(|waiting, other| {
        add(other, "still", &["5-0"]);
        wait(waiting, "XREAD BLOCK 0 STREAMS still $");
        for (line, reply) in [
            ("XSETID still 6", OK),
            ("XDEL still 5", ONE),
            ("XADD still MAXLEN 0 7 f v", &bulk(b"7-0")[..]),
            ("DEL still", ONE),
            ("SET still v", OK),
            ("DEL still", ONE),
            ("XADD still 1 f v", &bulk(b"1-0")),
        ] {
            run(other, line, reply);
        }
        waiting.expect_nothing_more();
        add(other, "still", &["8-0"]);
        waiting.expect_reply(&streams(&[("still", &["8-0 f v"])]));
    });
    with_another(|waiting, other| {
        add(other, "moved", &["5-0"]);
        for (key, line, reply) in [
            ("moved-copy", "COPY moved moved-copy", ONE),
            ("moved-name", "RENAME moved moved-name", OK),
        ] {
            wait(waiting, &format!("XREAD BLOCK 0 STREAMS {key} $"));
            run(other, line, reply);
            waiting.expect_reply(&streams(&[(key, &["5-0 f v"])]));
        }
    });
}

#[test]
fn waits_that_end() {
    with_another(|waiting, other| {
        add(other, "ends", &["1-0"]);
        for (id, time) in [("$", 60), ("1", 1), ("9", 30)] {
            let start = Instant::now();
            let line = format!("XREAD BLOCK {time} STREAMS ends-none ends {id} {id}");
            run(waiting, &line, NOTHING);
            let passed = start.elapsed();
            assert!(passed >= Duration::from_millis(time), "{passed:?}");
        }
        add(other, "ends", &["10-0"]);
        waiting.expect_nothing_more();
        run(
            waiting,
            "XREAD STREAMS ends 9",
            &streams(&[("ends", &["10-0 f v"])]),
        );
    });
}

#[test]
fn reads_in_a_transaction() {
    let replies = [
        b"*4\r\n",
        NOTHING,
        &streams(&[("inside", &["1-0 f v"])]),
        &bulk(b"2-0"),
        &streams(&[("inside", &["2-0 f v"])]),
    ]
    .concat();
    check(&[
        ("XADD inside 1 f v", &bulk(b"1-0")),
        ("MULTI", OK),
        ("XREAD BLOCK 0 STREAMS inside $", QUEUED),
        ("XREAD BLOCK 0 STREAMS inside 0", QUEUED),
        ("XADD inside 2 f v", QUEUED),
        ("XREAD BLOCK 0 STREAMS inside 1", QUEUED),
        ("EXEC", &replies),
    ]);
}

#[test]
fn deleted_entries_and_empty_streams() {
    on_connection(|connection| {
        add(connection, "gone", &["1-0", "2-0", "3-0", "4-0"]);
        for (line, reply) in [
            ("XDEL gone 4 4 1-0 77", TWO),
            ("XDEL gone 2 x", INVALID_ID),
            ("XLEN gone", TWO),
            ("XADD gone 4 f v", TOO_SMALL),
            ("XADD gone 4-* f v", &bulk(b"4-1")),
            ("XDEL gone 2 3 4-1", THREE),
            ("XLEN gone", ZERO),
            ("EXISTS gone", ONE),
            ("TYPE gone", b"+stream\r\n"),
            ("XRANGE gone - +", EMPTY),
            ("XREAD STREAMS gone 0", NOTHING),
            ("XADD gone 4-1 f v", TOO_SMALL),
            ("XADD gone 5 f v", &bulk(b"5-0")),
            ("DEL gone", ONE),
            ("XADD gone 1 f v", &bulk(b"1-0")),
            ("XDEL gone-none 1", ZERO),
            ("XDEL gone-none x", ZERO),
        ] {
            run(connection, line, reply);
        }
    });
}

#[test]
fn last_ids_that_are_set() {
    check(&[
        ("XSETID last 1", NO_KEY),
        ("XSETID last x", INVALID_ID),
        ("XADD last 5 f v", &bulk(b"5-0")),
        ("XSETID last 9-3", OK),
        ("XADD last 9-3 f v", TOO_SMALL),
        ("XSETID last 7", OK),
        ("XADD last 7-* f v", &bulk(b"7-1")),
        ("XSETID last 7", SET_TOO_SMALL),
        ("XSETID last *", INVALID_ID),
        ("XSETID last 8 ENTRIESADDED x", NOT_AN_INTEGER),
        (
            "XSETID last 8 ENTRIESADDED -1",
            b"-ERR entries_added must be positive\r\n",
        ),
        (
            "XSETID last 8 ENTRIESADDED 1",
            b"-ERR The entries_added specified in XSETID is smaller than \
              the target stream length\r\n",
        ),
        (
            "XSETID last 8 ENTRIESADDED 9 MAXDELETEDID 9",
            b"-ERR The ID specified in XSETID is smaller than the provided \
              max_deleted_entry_id\r\n",
        ),
        ("XSETID last 8 OTHER 9", SYNTAX),
        ("XSETID last 8 ENTRIESADDED 9 MAXDELETEDID 6", OK),
        ("XADD last 8 f v", TOO_SMALL),
    ]);
    on_connection(|connection| {
        expect_information(
            connection,
            "XINFO STREAM last",
            "*20",
            ["2", "8-0", "6-0", "9", "5-0"],
            &[
                ("groups", ZERO),
                ("first-entry", &entry("5-0 f v")),
                ("last-entry", &entry("7-1 f v")),
            ],
        );
    });
}

#[test]
fn information() {
    on_connection(|connection| {
        let ids: Vec<_> = (1..=12).map(|number| format!("{number}-0")).collect();
        let ids: Vec<_> = ids.iter().map(String::as_str).collect();
        add(connection, "info", &ids);
        run(connection, "XDEL info 1 4", TWO);
        run(connection, "XTRIM info MINID 3", ONE);
        let left: Vec<_> = ["3-0"].iter().chain(&ids[4..]).collect();
        let left: Vec<_> = left.iter().map(|id| format!("{id} f v")).collect();
        let left: Vec<_> = left.iter().map(String::as_str).collect();
        let numbers = ["9", "12-0", "4-0", "12", "3-0"];
        let ends: [(&str, &[u8]); 3] = [
            ("groups", ZERO),
            ("first-entry", &entry(left[0])),
            ("last-entry", &entry(left[8])),
        ];
        expect_information(connection, "xinfo stream info", "*20", numbers, &ends);
        add(connection, "info", &["13-0", "14-0"]);
        let numbers = ["11", "14-0", "4-0", "14", "3-0"];
        let all = [&left[..], &["13-0 f v", "14-0 f v"]].concat();
        for (option, count) in [("", 10), (" COUNT 2", 2), (" count 0", 11)] {
            let line = format!("XINFO STREAM info FULL{option}");
            let rest = [("entries", &entries(&all[..count])[..]), ("groups", EMPTY)];
            expect_information(connection, &line, "*18", numbers, &rest);
        }
        run(connection, "XTRIM info MAXLEN 0", b":11\r\n");
        let numbers = ["0", "14-0", "4-0", "14", "0-0"];
        let ends = [
            ("groups", ZERO),
            ("first-entry", MISSING),
            ("last-entry", MISSING),
        ];
        expect_information(connection, "XINFO STREAM info", "*20", numbers, &ends);
        for (line, reply) in [
            ("XINFO STREAM info-none", NO_KEY),
            ("XINFO STREAM info-none other", NO_KEY),
            ("XINFO STREAM info other", INFO_WORDS),
            ("XINFO STREAM info FULL COUNT", INFO_WORDS),
            ("XINFO STREAM info FULL COUNT x", NOT_AN_INTEGER),
            (
                "XINFO other",
                b"-ERR unknown subcommand 'other'. Try XINFO HELP.\r\n",
            ),
        ] {
            run(connection, line, reply);
        }
    });
}

#[test]
fn streams_as_keys() {
    on_connection(|connection| {
        add(connection, "keys-a", &["1-0", "2-0"]);
        let found = [b"*2\r\n$1\r\n0\r\n", &array(&["keys-c"])[..]].concat();
        for (line, reply) in [
            ("OBJECT ENCODING keys-a", &bulk(b"stream")[..]),
            ("XDEL keys-a 2", ONE),
            ("COPY keys-a keys-b", ONE),
            ("COPY keys-a keys-b", ZERO),
            ("XADD keys-b 2 f v", TOO_SMALL),
            ("XADD keys-b 3 f v", &bulk(b"3-0")),
            ("XLEN keys-a", ONE),
            ("COPY keys-a keys-b REPLACE", ONE),
            ("XRANGE keys-b - +", &entries(&["1-0 f v"])),
            ("RENAME keys-b keys-c", OK),
            ("XADD keys-c 2 f v", TOO_SMALL),
            ("DEL keys-a keys-b", ONE),
            ("SET keys-d v", OK),
            ("SCAN 0 MATCH keys-* COUNT 10000 TYPE stream", &found),
            ("EXPIRE keys-c 5000", ONE),
            ("XADD keys-c 3 f v", &bulk(b"3-0")),
            ("XTRIM keys-c MAXLEN 0", TWO),
        ] {
            run(connection, line, reply);
        }
        expect_seconds_left(connection, "keys-c", 5000);
        run(connection, "PEXPIRE keys-c 1", ONE);
        sleep(Duration::from_millis(20));
        run(connection, "XLEN keys-c", ZERO);
        run(connection, "XADD keys-c NOMKSTREAM 9 f v", MISSING);
        add(connection, "keys-c", &["1-0"]);
        run(connection, "TTL keys-c", b":-1\r\n");
    });
}

#[test]
fn watched_streams() {
    let cases: [(&str, &[u8], bool); 10] = [
        ("XADD seen NOMKSTREAM 1 f v", MISSING, false),
        ("XADD seen 1 f v", &bulk(b"1-0"), true),
        ("XADD seen 1 f v", TOO_SMALL, false),
        ("XDEL seen 5", ZERO, false),
        ("XTRIM seen MAXLEN 5", ZERO, false),
        ("XREAD STREAMS seen $", NOTHING, false),
        ("XSETID seen 3", OK, true),
        ("XDEL seen 1", ONE, true),
        ("XADD seen MAXLEN 0 4 f v", &bulk(b"4-0"), true),
        ("DEL seen", ONE, true),
    ];
    with_another(|watching, other| {
        for (line, reply, changed) in cases {
            println!("{line}");
            run(watching, "WATCH seen", OK);
            run(other, line, reply);
            run(watching, "MULTI", OK);
            run(watching, "PING", QUEUED);
            run(watching, "EXEC", if changed { NOTHING } else { PONG });
        }
    });
}

#[test]
fn any_bytes_and_many_entries() {
    on_connection(|connection| {
        let key = b"bytes\0\r\n\xff";
        let large = vec![b'x'; 100_000];
        let words: [&[u8]; 8] = [b"", b"", b"\0\r\n\xff", b"$-1\r\n", b"f", &large, b"f", b""];
        let start: [&[u8]; 3] = [b"XADD", key, b"1"];
        let add = [&start[..], &words].concat();
        exchange(connection, &request(&add), &bulk(b"1-0"));
        let entry = [b"*1\r\n*2\r\n", &bulk(b"1-0")[..], &array(&words)].concat();
        exchange(connection, &request(&[b"XRANGE", key, b"-", b"+"]), &entry);
        let read = [b"*1\r\n*2\r\n", &bulk(key)[..], &entry].concat();
        let xread = request(&[b"XREAD", b"STREAMS", key, b"0"]);
        exchange(connection, &xread, &read);

        let texts: Vec<_> = (1..=MANY)
            .map(|number| format!("{number}-{number} field-{} value-{number}", number % 7))
            .collect();
        let mut requests = Vec::new();
        let mut replies = Vec::new();
        for text in &texts {
            let line = format!("XADD many {text}");
            let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
            requests.extend(request(&words));
            replies.extend(bulk(words[2]));
        }
        exchange(connection, &requests, &replies);
        let mut texts: Vec<_> = texts.iter().map(String::as_str).collect();
        run(connection, "XLEN many", b":2000\r\n");
        run(connection, "XRANGE many - +", &entries(&texts));
        run(
            connection,
            "XRANGE many 700 (1301-1301",
            &entries(&texts[699..1300]),
        );
        run(
            connection,
            "XREAD COUNT 300 STREAMS many 1234-1234",
            &streams(&[("many", &texts[1234..1534])]),
        );
        run(connection, "XDEL many 1000-1000 1001-1001", TWO);
        texts.drain(999..1001);
        texts.reverse();
        run(connection, "XREVRANGE many + -", &entries(&texts));
    });
}

#[test]
fn replies_in_resp3() {
    on_connection(|connection| {
        receive(connection, "HELLO 3");
        run(connection, "XADD third 1 a b a c", &bulk(b"1-0"));
        run(connection, "XADD third 2 f v", &bulk(b"2-0"));
        let [a, b] = ["1-0 a b a c", "2-0 f v"];
        let read = [b"%1\r\n", &bulk(b"third")[..], &entries(&[a, b])].concat();
        for (line, reply) in [
            ("XRANGE third - +", &entries(&[a, b])[..]),
            ("XRANGE third - + COUNT 0", NULL),
            ("XRANGE third-none - +", EMPTY),
            ("XREAD STREAMS third third-none 0 0", &read),
            ("XREAD STREAMS third $", NULL),
            ("XREAD BLOCK 1 STREAMS third $", NULL),
            ("XADD third-none NOMKSTREAM 1 f v", NULL),
        ] {
            run(connection, line, reply);
        }
        let numbers = ["2", "2-0", "0-0", "2", "1-0"];
        let ends = [
            ("groups", ZERO),
            ("first-entry", &entry(a)[..]),
            ("last-entry", &entry(b)),
        ];
        expect_information(connection, "XINFO STREAM third", "%10", numbers, &ends);
        let rest = [("entries", &entries(&[a, b])[..]), ("groups", EMPTY)];
        let line = "XINFO STREAM third FULL";
        expect_information(connection, line, "%9", numbers, &rest);
        run(connection, "XTRIM third MAXLEN 0", TWO);
        let numbers = ["0", "2-0", "0-0", "2", "0-0"];
        let ends = [
            ("groups", ZERO),
            ("first-entry", NULL),
            ("last-entry", NULL),
        ];
        expect_information(connection, "XINFO STREAM third", "%10", numbers, &ends);
    });
}

#[test]
fn errors_of_additions_and_trims() {
    let words = wrong_words("xadd");
    check(&[
        ("SET wrong v", OK),
        ("XADD wrong 1 f v", WRONG_TYPE),
        ("XADD wrong 0-0 f v", ZERO_ID),
        ("XADD wrong 0-0 f", &words),
        ("XADD wrong x f", &words),
        ("XADD wrong MAXLEN x 0-0 f", NOT_AN_INTEGER),
        ("XADD wrong MAXLEN 1 f v", INVALID_ID),
        ("XADD wrong MAXLEN -1 1 f v", NEGATIVE_LENGTH),
        ("XADD wrong MAXLEN 2 MAXLEN 3 1 f v", TWO_LIMITS),
        ("XADD wrong MINID 2 MAXLEN 3 1 f v", TWO_LIMITS),
        ("XADD wrong MINID x 1 f v", INVALID_ID),
        ("XADD wrong MAXLEN 2 LIMIT 5 1 f v", LIMIT_WITHOUT_ABOUT),
        ("XADD wrong LIMIT 5 1 f v g", LIMIT_ALONE),
        ("XADD wrong MAXLEN ~ 2 LIMIT -1 1 f v", NEGATIVE_LIMIT),
        ("XTRIM wrong MAXLEN 1", WRONG_TYPE),
        ("XTRIM wrong OTHER 1", SYNTAX),
        ("XTRIM wrong NOMKSTREAM MAXLEN 3", SYNTAX),
        ("XTRIM wrong MAXLEN 3 x", SYNTAX),
        ("XTRIM wrong MAXLEN =", NOT_AN_INTEGER),
        ("XTRIM wrong MAXLEN -1", NEGATIVE_LENGTH),
        ("XTRIM wrong MINID (1", INVALID_ID),
        ("XTRIM wrong MAXLEN 1 MINID 3", TWO_LIMITS),
        ("XTRIM wrong MINID = 3 LIMIT 3", LIMIT_WITHOUT_ABOUT),
        ("XTRIM wrong LIMIT 3", LIMIT_ALONE),
        ("XTRIM wrong MINID ~ 3 LIMIT x", NOT_AN_INTEGER),
        ("XLEN wrong", WRONG_TYPE),
        ("XDEL wrong x", WRONG_TYPE),
        ("XSETID wrong 1", WRONG_TYPE),
        ("XSETID wrong x", INVALID_ID),
        ("XINFO STREAM wrong other", WRONG_TYPE),
        ("GET wrong", &bulk(b"v")),
        ("XADD wrong-string 1 f v", &bulk(b"1-0")),
        ("GET wrong-string", WRONG_TYPE),
        ("LPUSH wrong-string a", WRONG_TYPE),
        ("SET wrong-string v", OK),
    ]);
}

#[test]
fn numbers_of_words() {
    let commands = [
        ("xadd", "XADD k 1 f", [-5, 1, 1, 1]),
        ("xlen", "XLEN", [2, 1, 1, 1]),
        ("xlen", "XLEN k k", [2, 1, 1, 1]),
        ("xrange", "XRANGE k -", [-4, 1, 1, 1]),
        ("xrevrange", "XREVRANGE k +", [-4, 1, 1, 1]),
        ("xread", "XREAD STREAMS k", [-4, 0, 0, 0]),
        ("xdel", "XDEL k", [-3, 1, 1, 1]),
        ("xtrim", "XTRIM k MAXLEN", [-4, 1, 1, 1]),
        ("xsetid", "XSETID k", [-3, 1, 1, 1]),
        ("xinfo", "XINFO", [-2, 0, 0, 0]),
        ("xinfo|stream", "XINFO STREAM", [-3, 2, 2, 1]),
    ];
    on_connection(|connection| {
        for (command, line, expected) in commands {
            run(connection, line, &wrong_words(command));
            let reply = receive(connection, &format!("COMMAND INFO {command}"));
            let numbers: Vec<i64> = reply
                .lines()
                .filter_map(|line| line.strip_prefix(':')?.parse().ok())
                .take(4)
                .collect();
            assert_eq!(numbers, expected, "{command}");
        }
        run(connection, "XADD k 1 f v g", &wrong_words("xadd"));
        run(
            connection,
            "COMMAND GETKEYS XREAD COUNT 1 STREAMS a b 0 0",
            &array(&["a", "b"]),
        );
    });
}
