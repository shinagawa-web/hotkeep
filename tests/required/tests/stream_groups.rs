use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use support::{Connection, on_connection, on_connections, request};

const MARGIN: u128 = 5000;
const WRONG_TYPE: &str = "-WRONGTYPE Operation against a key holding the wrong kind of value";
const NO_STREAM: &str = "-ERR The XGROUP subcommand requires the key to exist. Note that \
    for CREATE you may want to use the MKSTREAM option to create an empty stream \
    automatically.";
const NOT_AN_ID: &str = "-ERR Invalid stream ID specified as stream command argument";
const NOT_A_NUMBER: &str = "-ERR value is not an integer or out of range";
const GROUP_EXISTS: &str = "-BUSYGROUP Consumer Group name already exists";
const SYNTAX: &str = "-ERR syntax error";
const NOTHING_PENDING: &str = "[:0 $-1 $-1 *-1]";
const GROUP_GONE: &str = "-NOGROUP No such key 'gone' or consumer group 'g' in XREADGROUP \
    with GROUP option";
const SEPARATORS: [char; 5] = [' ', '[', ']', '{', '}'];

fn send(connection: &mut Connection, line: &str) {
    println!("{line}");
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    line.truncate(line.len() - 2);
    String::from_utf8(line).unwrap()
}

fn read_reply(connection: &mut Connection) -> String {
    let line = read_line(connection);
    let (kind, rest) = line.split_at(1);
    let (open, close, values) = match (kind, rest.parse::<usize>()) {
        ("$", Ok(length)) => {
            let bytes = connection.receive_exactly(length + 2);
            return String::from_utf8(bytes[..length].to_vec()).unwrap();
        }
        ("*", Ok(count)) => ("[", "]", count),
        ("%", Ok(count)) => ("{", "}", 2 * count),
        _ => return line,
    };
    let values: Vec<_> = (0..values).map(|_| read_reply(connection)).collect();
    format!("{open}{}{close}", values.join(" "))
}

fn is_same_word(expected: &str, received: &str) -> bool {
    let number = || received.strip_prefix(':')?.parse::<u128>().ok();
    if expected == ":now" {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        number().is_some_and(|time| time.abs_diff(now.as_millis()) < MARGIN)
    } else if let Some(least) = expected.strip_suffix('~') {
        let least = least[1..].parse().unwrap();
        number().is_some_and(|time| (least..least + MARGIN).contains(&time))
    } else {
        expected == received
    }
}

fn is_same(expected: &str, received: &str) -> bool {
    let mut words = expected.split(SEPARATORS).zip(received.split(SEPARATORS));
    expected
        .matches(SEPARATORS)
        .eq(received.matches(SEPARATORS))
        && words.all(|(expected, received)| is_same_word(expected, received))
}

fn receive(connection: &mut Connection, expected: &str) {
    let received = read_reply(connection);
    assert!(
        is_same(expected, &received),
        "expected {expected}\nreceived {received}"
    );
}

fn run(connection: &mut Connection, line: &str, reply: &str) {
    send(connection, line);
    receive(connection, reply);
}

fn check(steps: &[(&str, &str)]) {
    on_connection(|connection| run_all(connection, steps));
}

fn run_all(connection: &mut Connection, steps: &[(&str, &str)]) {
    for (line, reply) in steps {
        run(connection, line, reply);
    }
}

fn wait(connection: &mut Connection, line: &str) {
    send(connection, line);
    connection.expect_nothing_more();
}

fn hello_3(connection: &mut Connection) {
    send(connection, "HELLO 3");
    read_reply(connection);
}

fn add(connection: &mut Connection, key: &str, count: usize) {
    for number in 1..=count {
        let id = format!("{number}-0");
        run(connection, &format!("XADD {key} {id} n {number}"), &id);
    }
}

#[test]
fn creating_groups() {
    check(&[
        ("XGROUP CREATE create g $", NO_STREAM),
        ("XGROUP CREATE create g $ MKSTREAM", "+OK"),
        ("TYPE create", "+stream"),
        ("XLEN create", ":0"),
        ("XGROUP CREATE create g 0", GROUP_EXISTS),
        ("XGROUP CREATE create g 0 MKSTREAM", GROUP_EXISTS),
        ("XADD create 1-0 a 1", "1-0"),
        ("XADD create 2-0 a 2", "2-0"),
        ("xgroup create create end $", "+OK"),
        ("XGROUP CREATE create whole 0-0 ENTRIESREAD 1", "+OK"),
        ("XGROUP CREATE create part 1", "+OK"),
        ("XGROUP CREATE create far 9-9 entriesread 7", "+OK"),
        (
            "XINFO GROUPS create",
            "[[name end consumers :0 pending :0 last-delivered-id 2-0 entries-read $-1 \
             lag :0] [name far consumers :0 pending :0 last-delivered-id 9-9 \
             entries-read :7 lag :-5] [name g consumers :0 pending :0 last-delivered-id \
             0-0 entries-read $-1 lag :2] [name part consumers :0 pending :0 \
             last-delivered-id 1-0 entries-read $-1 lag :1] [name whole consumers :0 \
             pending :0 last-delivered-id 0-0 entries-read :1 lag :2]]",
        ),
        ("XREADGROUP GROUP end c STREAMS create >", "*-1"),
        (
            "XREADGROUP GROUP part c STREAMS create >",
            "[[create [[2-0 [a 2]]]]]",
        ),
    ]);
}

#[test]
fn errors_of_creating_groups() {
    check(&[
        ("SET create-text a", "+OK"),
        ("XGROUP CREATE create-text g $ MKSTREAM", WRONG_TYPE),
        ("XGROUP CREATE create-error g x MKSTREAM", NOT_AN_ID),
        ("XGROUP CREATE create-error g - MKSTREAM", NOT_AN_ID),
        ("XGROUP CREATE create-error g 1-x MKSTREAM", NOT_AN_ID),
        (
            "XGROUP CREATE create-error g 0 NONSENSE",
            "-ERR unknown subcommand or wrong number of arguments for 'CREATE'. Try \
             XGROUP HELP.",
        ),
        (
            "XGROUP CREATE create-error g 0 ENTRIESREAD",
            "-ERR unknown subcommand or wrong number of arguments for 'CREATE'. Try \
             XGROUP HELP.",
        ),
        (
            "XGROUP CREATE create-error g 0 MKSTREAM ENTRIESREAD x",
            NOT_A_NUMBER,
        ),
        (
            "XGROUP CREATE create-error g 0 MKSTREAM ENTRIESREAD -2",
            "-ERR value for ENTRIESREAD must be positive or -1",
        ),
        ("EXISTS create-error", ":0"),
        (
            "XGROUP CREATE create-error g 0 MKSTREAM ENTRIESREAD -1",
            "+OK",
        ),
        (
            "XGROUP CREATE create-error g",
            "-ERR wrong number of arguments for 'xgroup|create' command",
        ),
        (
            "XGROUP",
            "-ERR wrong number of arguments for 'xgroup' command",
        ),
        (
            "XGROUP NONSENSE create-error g",
            "-ERR unknown subcommand 'NONSENSE'. Try XGROUP HELP.",
        ),
        (
            "XGROUP DESTROY create-error",
            "-ERR wrong number of arguments for 'xgroup|destroy' command",
        ),
        (
            "XGROUP SETID create-error g",
            "-ERR wrong number of arguments for 'xgroup|setid' command",
        ),
    ]);
}

#[test]
fn moving_and_destroying_groups() {
    on_connection(|connection| {
        add(connection, "move", 3);
        run_all(
            connection,
            &[
                ("XGROUP CREATE move g 0", "+OK"),
                (
                    "XREADGROUP GROUP g c STREAMS move >",
                    "[[move [[1-0 [n 1]] [2-0 [n 2]] [3-0 [n 3]]]]]",
                ),
                ("XGROUP SETID move g 2", "+OK"),
                (
                    "XREADGROUP GROUP g c STREAMS move >",
                    "[[move [[3-0 [n 3]]]]]",
                ),
                ("XGROUP SETID move g $", "+OK"),
                ("XREADGROUP GROUP g c STREAMS move >", "*-1"),
                ("XGROUP SETID move g 0 ENTRIESREAD 0", "+OK"),
                (
                    "XINFO GROUPS move",
                    "[[name g consumers :1 pending :3 last-delivered-id 0-0 entries-read :0 lag \
                     :3]]",
                ),
                ("XGROUP SETID move g x", NOT_AN_ID),
                (
                    "XGROUP SETID move g 0 ENTRIESREAD -5",
                    "-ERR value for ENTRIESREAD must be positive or -1",
                ),
                (
                    "XGROUP SETID move g 0 MKSTREAM",
                    "-ERR unknown subcommand or wrong number of arguments for 'SETID'. Try \
                     XGROUP HELP.",
                ),
                (
                    "XGROUP SETID move other 0",
                    "-NOGROUP No such consumer group 'other' for key name 'move'",
                ),
                ("XGROUP SETID move-missing g 0", NO_STREAM),
                ("XGROUP DESTROY move other", ":0"),
                ("XGROUP DESTROY move-missing g", NO_STREAM),
                ("XGROUP DESTROY move g", ":1"),
                ("XGROUP DESTROY move g", ":0"),
                (
                    "XPENDING move g",
                    "-NOGROUP No such key 'move' or consumer group 'g'",
                ),
            ],
        );
    });
}

#[test]
fn consumers() {
    on_connection(|connection| {
        add(connection, "consumers", 2);
        run_all(
            connection,
            &[
                ("XGROUP CREATE consumers g 0", "+OK"),
                ("XGROUP CREATECONSUMER consumers g alice", ":1"),
                ("XGROUP CREATECONSUMER consumers g alice", ":0"),
                (
                    "XREADGROUP GROUP g bob COUNT 1 STREAMS consumers >",
                    "[[consumers [[1-0 [n 1]]]]]",
                ),
                (
                    "XINFO CONSUMERS consumers g",
                    "[[name alice pending :0 idle :0~ inactive :-1] [name bob pending :1 idle \
                     :0~ inactive :0~]]",
                ),
                ("XGROUP DELCONSUMER consumers g bob", ":1"),
                ("XGROUP DELCONSUMER consumers g bob", ":0"),
                ("XPENDING consumers g", NOTHING_PENDING),
                (
                    "XREADGROUP GROUP g alice STREAMS consumers >",
                    "[[consumers [[2-0 [n 2]]]]]",
                ),
                (
                    "XGROUP CREATECONSUMER consumers other a",
                    "-NOGROUP No such consumer group 'other' for key name 'consumers'",
                ),
                (
                    "XGROUP DELCONSUMER consumers other a",
                    "-NOGROUP No such consumer group 'other' for key name 'consumers'",
                ),
                ("XGROUP CREATECONSUMER consumers-missing g a", NO_STREAM),
                ("XGROUP DELCONSUMER consumers-missing g a", NO_STREAM),
                (
                    "XINFO CONSUMERS consumers other",
                    "-NOGROUP No such consumer group 'other' for key name 'consumers'",
                ),
                ("XINFO CONSUMERS consumers-missing g", "-ERR no such key"),
                ("XINFO GROUPS consumers-missing", "-ERR no such key"),
                (
                    "XGROUP CREATECONSUMER consumers g",
                    "-ERR wrong number of arguments for 'xgroup|createconsumer' command",
                ),
                (
                    "XGROUP DELCONSUMER consumers g a b",
                    "-ERR wrong number of arguments for 'xgroup|delconsumer' command",
                ),
            ],
        );
    });
}

#[test]
fn new_entries_and_own_history() {
    on_connection(|connection| {
        add(connection, "history", 4);
        run_all(
            connection,
            &[
                ("XGROUP CREATE history g 0", "+OK"),
                (
                    "XREADGROUP GROUP g a COUNT 1 STREAMS history >",
                    "[[history [[1-0 [n 1]]]]]",
                ),
                (
                    "XREADGROUP GROUP g b COUNT 2 STREAMS history >",
                    "[[history [[2-0 [n 2]] [3-0 [n 3]]]]]",
                ),
                (
                    "XREADGROUP GROUP g a COUNT 0 STREAMS history >",
                    "[[history [[4-0 [n 4]]]]]",
                ),
                ("XREADGROUP GROUP g a STREAMS history >", "*-1"),
                (
                    "XREADGROUP GROUP g a STREAMS history 0",
                    "[[history [[1-0 [n 1]] [4-0 [n 4]]]]]",
                ),
                (
                    "XREADGROUP GROUP g a STREAMS history 1",
                    "[[history [[4-0 [n 4]]]]]",
                ),
                (
                    "XREADGROUP GROUP g b COUNT 1 STREAMS history 0-0",
                    "[[history [[2-0 [n 2]]]]]",
                ),
                (
                    "XREADGROUP GROUP g b BLOCK 0 STREAMS history 3-0",
                    "[[history []]]",
                ),
                ("XACK history g 2-0", ":1"),
                (
                    "XREADGROUP GROUP g b STREAMS history 0",
                    "[[history [[3-0 [n 3]]]]]",
                ),
                ("XREADGROUP GROUP g new STREAMS history 0", "[[history []]]"),
                (
                    "XPENDING history g - + 10",
                    "[[1-0 a :0~ :2] [3-0 b :0~ :2] [4-0 a :0~ :3]]",
                ),
            ],
        );
    });
}

#[test]
fn reading_without_acknowledging() {
    on_connection(|connection| {
        add(connection, "noack", 2);
        run_all(
            connection,
            &[
                ("XGROUP CREATE noack g 0", "+OK"),
                (
                    "XREADGROUP GROUP g c COUNT 1 NOACK STREAMS noack >",
                    "[[noack [[1-0 [n 1]]]]]",
                ),
                ("XPENDING noack g", NOTHING_PENDING),
                ("XREADGROUP GROUP g c NOACK STREAMS noack 0", "[[noack []]]"),
                (
                    "xreadgroup group g c noack count 5 streams noack >",
                    "[[noack [[2-0 [n 2]]]]]",
                ),
                ("XREADGROUP GROUP g c NOACK STREAMS noack >", "*-1"),
                (
                    "XINFO GROUPS noack",
                    "[[name g consumers :1 pending :0 last-delivered-id 2-0 entries-read :2 lag \
                     :0]]",
                ),
            ],
        );
    });
}

#[test]
fn several_streams() {
    on_connection(|connection| {
        add(connection, "several-a", 2);
        add(connection, "several-b", 1);
        run_all(
            connection,
            &[
                ("XGROUP CREATE several-a g 0", "+OK"),
                (
                    "XREADGROUP GROUP g c STREAMS several-a several-b > >",
                    "-NOGROUP No such key 'several-b' or consumer group 'g' in XREADGROUP with \
                     GROUP option",
                ),
                ("XPENDING several-a g", NOTHING_PENDING),
                ("XGROUP CREATE several-b g 0", "+OK"),
                (
                    "XREADGROUP GROUP g c COUNT 1 STREAMS several-a several-b > >",
                    "[[several-a [[1-0 [n 1]]]] [several-b [[1-0 [n 1]]]]]",
                ),
                (
                    "XREADGROUP GROUP g c STREAMS several-b several-a > >",
                    "[[several-a [[2-0 [n 2]]]]]",
                ),
                (
                    "XREADGROUP GROUP g c STREAMS several-b several-a > 1",
                    "[[several-a [[2-0 [n 2]]]]]",
                ),
                (
                    "XREADGROUP GROUP g c STREAMS several-b several-a 5 >",
                    "[[several-b []]]",
                ),
            ],
        );
    });
}

#[test]
fn errors_of_reading() {
    check(&[
        ("XGROUP CREATE read-error g 0 MKSTREAM", "+OK"),
        ("SET read-error-text a", "+OK"),
        ("XREADGROUP GROUP g c STREAMS read-error-text >", WRONG_TYPE),
        (
            "XREADGROUP GROUP g c STREAMS read-error-missing >",
            "-NOGROUP No such key 'read-error-missing' or consumer group 'g' in \
             XREADGROUP with GROUP option",
        ),
        (
            "XREADGROUP GROUP other c STREAMS read-error >",
            "-NOGROUP No such key 'read-error' or consumer group 'other' in XREADGROUP \
             with GROUP option",
        ),
        (
            "XREADGROUP GROUP g c STREAMS read-error $",
            "-ERR The $ ID is meaningless in the context of XREADGROUP: you want to \
             read the history of this consumer by specifying a proper ID, or use the > \
             ID to get new messages. The $ ID would just return an empty result set.",
        ),
        (
            "XREADGROUP GROUP g c STREAMS read-error +",
            "-ERR The + ID is meaningless in the context of XREADGROUP: you want to \
             read the history of this consumer by specifying a proper ID, or use the > \
             ID to get new messages. The + ID would just return an empty result set.",
        ),
        ("XREADGROUP GROUP g c STREAMS read-error x", NOT_AN_ID),
        (
            "XREADGROUP GROUP g c STREAMS read-error read-error >",
            "-ERR Unbalanced 'xreadgroup' list of streams: for each stream key an ID or \
             '>' must be specified.",
        ),
        (
            "XREADGROUP COUNT 1 NOACK STREAMS read-error >",
            "-ERR Missing GROUP option for XREADGROUP",
        ),
        (
            "XREADGROUP GROUP g c COUNT x STREAMS read-error >",
            NOT_A_NUMBER,
        ),
        (
            "XREADGROUP GROUP g c BLOCK x STREAMS read-error >",
            "-ERR timeout is not an integer or out of range",
        ),
        (
            "XREADGROUP GROUP g c BLOCK -1 STREAMS read-error >",
            "-ERR timeout is negative",
        ),
        ("XREADGROUP GROUP g c NONSENSE STREAMS read-error >", SYNTAX),
        (
            "XREADGROUP GROUP g c STREAMS read-error",
            "-ERR wrong number of arguments for 'xreadgroup' command",
        ),
        (
            "XREAD GROUP g c STREAMS read-error >",
            "-ERR The GROUP option is only supported by XREADGROUP. You called XREAD \
             instead.",
        ),
        (
            "XREAD STREAMS read-error >",
            "-ERR The > ID can be specified only when calling XREADGROUP using the \
             GROUP <group> <consumer> option.",
        ),
        ("XINFO CONSUMERS read-error g", "[]"),
    ]);
}

#[test]
fn waiting_for_an_entry() {
    on_connections(3, |connections| {
        let [first, second, other] = connections else {
            unreachable!()
        };
        run(other, "XGROUP CREATE wake g $ MKSTREAM", "+OK");
        let start = Instant::now();
        run(first, "XREADGROUP GROUP g a BLOCK 50 STREAMS wake >", "*-1");
        assert!(start.elapsed() >= Duration::from_millis(50));
        wait(first, "XREADGROUP GROUP g a BLOCK 0 STREAMS wake >");
        wait(second, "XREADGROUP GROUP g b BLOCK 60000 STREAMS wake >");
        run(other, "XADD wake 1-0 n 1", "1-0");
        receive(first, "[[wake [[1-0 [n 1]]]]]");
        second.expect_nothing_more();
        run(other, "XADD wake 2-0 n 2", "2-0");
        receive(second, "[[wake [[2-0 [n 2]]]]]");
        run(
            other,
            "XPENDING wake g - + 10",
            "[[1-0 a :0~ :1] [2-0 b :0~ :1]]",
        );
        run(
            other,
            "XINFO GROUPS wake",
            "[[name g consumers :2 pending :2 last-delivered-id 2-0 entries-read :2 lag \
             :0]]",
        );
    });
}

#[test]
fn waiting_until_the_group_is_gone() {
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        let read = "XREADGROUP GROUP g c BLOCK 0 STREAMS gone >";
        run(other, "XGROUP CREATE gone g $ MKSTREAM", "+OK");
        wait(waiting, read);
        run(other, "XGROUP DESTROY gone g", ":1");
        receive(waiting, GROUP_GONE);
        run(other, "XGROUP CREATE gone g $", "+OK");
        wait(waiting, read);
        run(other, "DEL gone", ":1");
        receive(waiting, GROUP_GONE);
        run(other, "XGROUP CREATE gone g $ MKSTREAM", "+OK");
        wait(waiting, read);
        run(other, "SET gone text", "+OK");
        receive(waiting, WRONG_TYPE);
    });
}

#[test]
fn pending_entries() {
    on_connection(|connection| {
        add(connection, "pending", 4);
        run_all(
            connection,
            &[
                ("XGROUP CREATE pending g 0", "+OK"),
                ("XPENDING pending g", NOTHING_PENDING),
                ("XPENDING pending g - + 10", "[]"),
                (
                    "XREADGROUP GROUP g bob COUNT 1 STREAMS pending >",
                    "[[pending [[1-0 [n 1]]]]]",
                ),
                (
                    "XREADGROUP GROUP g alice STREAMS pending >",
                    "[[pending [[2-0 [n 2]] [3-0 [n 3]] [4-0 [n 4]]]]]",
                ),
                (
                    "XCLAIM pending g alice 0 4-0 IDLE 20000 RETRYCOUNT 7 JUSTID",
                    "[4-0]",
                ),
                ("XPENDING pending g", "[:4 1-0 4-0 [[alice 3] [bob 1]]]"),
                (
                    "XPENDING pending g - + 10",
                    "[[1-0 bob :0~ :1] [2-0 alice :0~ :1] [3-0 alice :0~ :1] [4-0 alice :20000~ \
                     :7]]",
                ),
                (
                    "XPENDING pending g - + 2",
                    "[[1-0 bob :0~ :1] [2-0 alice :0~ :1]]",
                ),
                ("XPENDING pending g - + 0", "[]"),
                ("XPENDING pending g - + -1", "[]"),
                (
                    "XPENDING pending g 2 3 10",
                    "[[2-0 alice :0~ :1] [3-0 alice :0~ :1]]",
                ),
                ("XPENDING pending g (1-0 (3-0 10", "[[2-0 alice :0~ :1]]"),
                ("XPENDING pending g + - 10", "[]"),
                ("XPENDING pending g - + 10 bob", "[[1-0 bob :0~ :1]]"),
                ("XPENDING pending g - + 10 nobody", "[]"),
                (
                    "XPENDING pending g IDLE 10000 - + 10",
                    "[[4-0 alice :20000~ :7]]",
                ),
                ("xpending pending g idle 10000 - + 10 bob", "[]"),
            ],
        );
    });
}

#[test]
fn errors_of_pending_entries() {
    check(&[
        ("XGROUP CREATE pending-error g 0 MKSTREAM", "+OK"),
        ("SET pending-error-text a", "+OK"),
        ("XPENDING pending-error-text g", WRONG_TYPE),
        (
            "XPENDING pending-error-missing g",
            "-NOGROUP No such key 'pending-error-missing' or consumer group 'g'",
        ),
        (
            "XPENDING pending-error other - + 1",
            "-NOGROUP No such key 'pending-error' or consumer group 'other'",
        ),
        (
            "XPENDING pending-error",
            "-ERR wrong number of arguments for 'xpending' command",
        ),
        ("XPENDING pending-error g -", SYNTAX),
        ("XPENDING pending-error g - +", SYNTAX),
        ("XPENDING pending-error g x + 1", NOT_AN_ID),
        ("XPENDING pending-error g - + x", NOT_A_NUMBER),
        ("XPENDING pending-error g IDLE x - + 1", NOT_A_NUMBER),
        ("XPENDING pending-error g IDLE 1 - +", SYNTAX),
        ("XPENDING pending-error g - + 1 c more", "[]"),
    ]);
}

#[test]
fn acknowledging() {
    on_connection(|connection| {
        add(connection, "ack", 3);
        run_all(
            connection,
            &[
                ("XGROUP CREATE ack g 0", "+OK"),
                ("XGROUP CREATE ack other 0", "+OK"),
                (
                    "XREADGROUP GROUP g c STREAMS ack >",
                    "[[ack [[1-0 [n 1]] [2-0 [n 2]] [3-0 [n 3]]]]]",
                ),
                (
                    "XREADGROUP GROUP other c COUNT 1 STREAMS ack >",
                    "[[ack [[1-0 [n 1]]]]]",
                ),
                ("XACK ack g 1-0 1-0 9-9", ":1"),
                ("XACK ack g 1-0", ":0"),
                ("XACK ack g 2-0 x", NOT_AN_ID),
                ("XACK ack g 2 3", ":2"),
                ("XPENDING ack g", NOTHING_PENDING),
                ("XPENDING ack other", "[:1 1-0 1-0 [[c 1]]]"),
                ("XACK ack missing 1-0", ":0"),
                ("XACK ack-missing g 1-0", ":0"),
                (
                    "XACK ack g",
                    "-ERR wrong number of arguments for 'xack' command",
                ),
                ("SET ack-text a", "+OK"),
                ("XACK ack-text g 1-0", WRONG_TYPE),
                ("XLEN ack", ":3"),
            ],
        );
    });
}

#[test]
fn claiming() {
    on_connection(|connection| {
        add(connection, "claim", 4);
        run_all(
            connection,
            &[
                ("XGROUP CREATE claim g 0", "+OK"),
                (
                    "XREADGROUP GROUP g a COUNT 3 STREAMS claim >",
                    "[[claim [[1-0 [n 1]] [2-0 [n 2]] [3-0 [n 3]]]]]",
                ),
                ("XCLAIM claim g b 60000 1-0 2-0", "[]"),
                (
                    "XCLAIM claim g b 0 1-0 2-0 4-0 9-9",
                    "[[1-0 [n 1]] [2-0 [n 2]]]",
                ),
                ("XCLAIM claim g b 0 1-0 JUSTID", "[1-0]"),
                (
                    "XPENDING claim g - + 10",
                    "[[1-0 b :0~ :2] [2-0 b :0~ :2] [3-0 a :0~ :1]]",
                ),
                ("XCLAIM claim g b 0 4-0 9-9 FORCE", "[[4-0 [n 4]]]"),
                (
                    "XCLAIM claim g c 0 3-0 IDLE 90000 RETRYCOUNT 5",
                    "[[3-0 [n 3]]]",
                ),
                ("XCLAIM claim g d 60000 3-0 2-0 TIME 1000 JUSTID", "[3-0]"),
                ("XCLAIM claim g d 0 2-0 LASTID 8-0 JUSTID", "[2-0]"),
                (
                    "XPENDING claim g - + 10",
                    "[[1-0 b :0~ :2] [2-0 d :0~ :2] [3-0 d :now :5] [4-0 b :0~ :2]]",
                ),
                (
                    "XINFO GROUPS claim",
                    "[[name g consumers :4 pending :4 last-delivered-id 8-0 entries-read :3 lag \
                     :1]]",
                ),
                ("XCLAIM claim g e 0 7-7", "[]"),
                (
                    "XINFO CONSUMERS claim g",
                    "[[name a pending :0 idle :0~ inactive :0~] [name b pending :2 idle :0~ \
                     inactive :0~] [name c pending :0 idle :0~ inactive :0~] [name d pending :2 \
                     idle :0~ inactive :0~] [name e pending :0 idle :0~ inactive :-1]]",
                ),
            ],
        );
    });
}

#[test]
fn errors_of_claiming() {
    check(&[
        ("XGROUP CREATE claim-error g 0 MKSTREAM", "+OK"),
        ("SET claim-error-text a", "+OK"),
        ("XCLAIM claim-error-text g c 0 1-0", WRONG_TYPE),
        (
            "XCLAIM claim-error-missing g c 0 1-0",
            "-NOGROUP No such key 'claim-error-missing' or consumer group 'g'",
        ),
        (
            "XCLAIM claim-error other c 0 1-0",
            "-NOGROUP No such key 'claim-error' or consumer group 'other'",
        ),
        (
            "XCLAIM claim-error g c x 1-0",
            "-ERR Invalid min-idle-time argument for XCLAIM",
        ),
        ("XCLAIM claim-error g c -5 1-0", "[]"),
        (
            "XCLAIM claim-error g c 0 x",
            "-ERR Unrecognized XCLAIM option 'x'",
        ),
        (
            "XCLAIM claim-error g c 0 1-0 NONSENSE",
            "-ERR Unrecognized XCLAIM option 'NONSENSE'",
        ),
        (
            "XCLAIM claim-error g c 0 1-0 IDLE x",
            "-ERR Invalid IDLE option argument for XCLAIM",
        ),
        (
            "XCLAIM claim-error g c 0 1-0 TIME x",
            "-ERR Invalid TIME option argument for XCLAIM",
        ),
        ("XCLAIM claim-error g c 0 1-0 RETRYCOUNT -1", "[]"),
        ("XCLAIM claim-error g c 0 1-0 LASTID x", NOT_AN_ID),
        (
            "XCLAIM claim-error g c 0",
            "-ERR wrong number of arguments for 'xclaim' command",
        ),
        ("XAUTOCLAIM claim-error-text g c 0 0", WRONG_TYPE),
        (
            "XAUTOCLAIM claim-error-missing g c 0 0",
            "-NOGROUP No such key 'claim-error-missing' or consumer group 'g'",
        ),
        (
            "XAUTOCLAIM claim-error other c 0 0",
            "-NOGROUP No such key 'claim-error' or consumer group 'other'",
        ),
        (
            "XAUTOCLAIM claim-error g c x 0",
            "-ERR Invalid min-idle-time argument for XAUTOCLAIM",
        ),
        ("XAUTOCLAIM claim-error g c 0 x", NOT_AN_ID),
        (
            "XAUTOCLAIM claim-error g c 0 0 COUNT 0",
            "-ERR COUNT must be > 0",
        ),
        ("XAUTOCLAIM claim-error g c 0 0 COUNT", SYNTAX),
        ("XAUTOCLAIM claim-error g c 0 0 NONSENSE", SYNTAX),
        (
            "XAUTOCLAIM claim-error g c 0",
            "-ERR wrong number of arguments for 'xautoclaim' command",
        ),
    ]);
}

#[test]
fn claiming_one_after_another() {
    on_connection(|connection| {
        add(connection, "auto", 5);
        run_all(
            connection,
            &[
                ("XGROUP CREATE auto g 0", "+OK"),
                (
                    "XREADGROUP GROUP g a STREAMS auto >",
                    "[[auto [[1-0 [n 1]] [2-0 [n 2]] [3-0 [n 3]] [4-0 [n 4]] [5-0 [n 5]]]]]",
                ),
                ("XAUTOCLAIM auto g b 60000 0", "[0-0 [] []]"),
                (
                    "XAUTOCLAIM auto g b 0 0 COUNT 2",
                    "[3-0 [[1-0 [n 1]] [2-0 [n 2]]] []]",
                ),
                (
                    "XAUTOCLAIM auto g b 0 (3-0 COUNT 1 JUSTID",
                    "[5-0 [4-0] []]",
                ),
                ("XDEL auto 3-0 5-0", ":2"),
                (
                    "XAUTOCLAIM auto g c 0 3-0 COUNT 2",
                    "[5-0 [[4-0 [n 4]]] [3-0]]",
                ),
                (
                    "XPENDING auto g - + 10",
                    "[[1-0 b :0~ :2] [2-0 b :0~ :2] [4-0 c :0~ :2] [5-0 a :0~ :1]]",
                ),
                (
                    "XAUTOCLAIM auto g c 0 - JUSTID",
                    "[0-0 [1-0 2-0 4-0] [5-0]]",
                ),
                ("XPENDING auto g", "[:3 1-0 4-0 [[c 3]]]"),
            ],
        );
    });
}

#[test]
fn removed_entries_stay_pending() {
    on_connection(|connection| {
        add(connection, "removed", 5);
        run_all(
            connection,
            &[
                ("XGROUP CREATE removed g 0", "+OK"),
                (
                    "XREADGROUP GROUP g a COUNT 4 STREAMS removed >",
                    "[[removed [[1-0 [n 1]] [2-0 [n 2]] [3-0 [n 3]] [4-0 [n 4]]]]]",
                ),
                ("XDEL removed 2-0", ":1"),
                ("XTRIM removed MAXLEN 2", ":2"),
                ("XPENDING removed g", "[:4 1-0 4-0 [[a 4]]]"),
                (
                    "XREADGROUP GROUP g a STREAMS removed 0",
                    "[[removed [[1-0 *-1] [2-0 *-1] [3-0 *-1] [4-0 [n 4]]]]]",
                ),
                ("XCLAIM removed g b 0 1-0 4-0", "[[4-0 [n 4]]]"),
                (
                    "XPENDING removed g - + 10",
                    "[[2-0 a :0~ :1] [3-0 a :0~ :1] [4-0 b :0~ :3]]",
                ),
                ("XCLAIM removed g b 0 3-0 JUSTID", "[]"),
                ("XACK removed g 2-0", ":1"),
                ("XPENDING removed g", "[:1 4-0 4-0 [[b 1]]]"),
                (
                    "XREADGROUP GROUP g a STREAMS removed >",
                    "[[removed [[5-0 [n 5]]]]]",
                ),
            ],
        );
    });
}

#[test]
fn lag_and_entries_read() {
    on_connection(|connection| {
        add(connection, "lag", 5);
        run_all(
            connection,
            &[
                ("XGROUP CREATE lag g 0", "+OK"),
                ("XGROUP CREATE lag middle 2-0", "+OK"),
                ("XGROUP CREATE lag end $", "+OK"),
                (
                    "XREADGROUP GROUP g c COUNT 2 STREAMS lag >",
                    "[[lag [[1-0 [n 1]] [2-0 [n 2]]]]]",
                ),
                (
                    "XREADGROUP GROUP middle c COUNT 1 STREAMS lag >",
                    "[[lag [[3-0 [n 3]]]]]",
                ),
                (
                    "XINFO GROUPS lag",
                    "[[name end consumers :0 pending :0 last-delivered-id 5-0 entries-read $-1 \
                     lag :0] [name g consumers :1 pending :2 last-delivered-id 2-0 entries-read \
                     :2 lag :3] [name middle consumers :1 pending :1 last-delivered-id 3-0 \
                     entries-read $-1 lag $-1]]",
                ),
                ("XDEL lag 4-0", ":1"),
                ("XADD lag 6-0 n 6", "6-0"),
                (
                    "XINFO GROUPS lag",
                    "[[name end consumers :0 pending :0 last-delivered-id 5-0 entries-read $-1 \
                     lag $-1] [name g consumers :1 pending :2 last-delivered-id 2-0 entries-read \
                     :2 lag $-1] [name middle consumers :1 pending :1 last-delivered-id 3-0 \
                     entries-read $-1 lag $-1]]",
                ),
                (
                    "XREADGROUP GROUP middle c STREAMS lag >",
                    "[[lag [[5-0 [n 5]] [6-0 [n 6]]]]]",
                ),
                (
                    "XREADGROUP GROUP g c STREAMS lag >",
                    "[[lag [[3-0 [n 3]] [5-0 [n 5]] [6-0 [n 6]]]]]",
                ),
                (
                    "XINFO GROUPS lag",
                    "[[name end consumers :0 pending :0 last-delivered-id 5-0 entries-read $-1 \
                     lag $-1] [name g consumers :1 pending :5 last-delivered-id 6-0 entries-read \
                     :6 lag :0] [name middle consumers :1 pending :3 last-delivered-id 6-0 \
                     entries-read :6 lag :0]]",
                ),
                ("XTRIM lag MAXLEN 0", ":5"),
                (
                    "XINFO GROUPS lag",
                    "[[name end consumers :0 pending :0 last-delivered-id 5-0 entries-read $-1 \
                     lag :0] [name g consumers :1 pending :5 last-delivered-id 6-0 entries-read \
                     :6 lag :0] [name middle consumers :1 pending :3 last-delivered-id 6-0 \
                     entries-read :6 lag :0]]",
                ),
            ],
        );
    });
}

#[test]
fn whole_stream_information() {
    on_connection(|connection| {
        add(connection, "full", 3);
        run_all(
            connection,
            &[
                ("XGROUP CREATE full g 0", "+OK"),
                ("XGROUP CREATE full empty $", "+OK"),
                (
                    "XREADGROUP GROUP g a COUNT 2 STREAMS full >",
                    "[[full [[1-0 [n 1]] [2-0 [n 2]]]]]",
                ),
                ("XGROUP CREATECONSUMER full g b", ":1"),
                (
                    "XINFO STREAM full",
                    "[length :3 radix-tree-keys :0~ radix-tree-nodes :0~ last-generated-id 3-0 \
                     max-deleted-entry-id 0-0 entries-added :3 recorded-first-entry-id 1-0 \
                     groups :2 first-entry [1-0 [n 1]] last-entry [3-0 [n 3]]]",
                ),
                (
                    "XINFO STREAM full FULL",
                    "[length :3 radix-tree-keys :0~ radix-tree-nodes :0~ last-generated-id 3-0 \
                     max-deleted-entry-id 0-0 entries-added :3 recorded-first-entry-id 1-0 \
                     entries [[1-0 [n 1]] [2-0 [n 2]] [3-0 [n 3]]] groups [[name empty \
                     last-delivered-id 3-0 entries-read $-1 lag :0 pel-count :0 pending [] \
                     consumers []] [name g last-delivered-id 2-0 entries-read :2 lag :1 \
                     pel-count :2 pending [[1-0 a :now :1] [2-0 a :now :1]] consumers [[name a \
                     seen-time :now active-time :now pel-count :2 pending [[1-0 :now :1] [2-0 \
                     :now :1]]] [name b seen-time :now active-time :-1 pel-count :0 pending \
                     []]]]]]",
                ),
                (
                    "XINFO STREAM full FULL COUNT 1",
                    "[length :3 radix-tree-keys :0~ radix-tree-nodes :0~ last-generated-id 3-0 \
                     max-deleted-entry-id 0-0 entries-added :3 recorded-first-entry-id 1-0 \
                     entries [[1-0 [n 1]]] groups [[name empty last-delivered-id 3-0 \
                     entries-read $-1 lag :0 pel-count :0 pending [] consumers []] [name g \
                     last-delivered-id 2-0 entries-read :2 lag :1 pel-count :2 pending [[1-0 a \
                     :now :1]] consumers [[name a seen-time :now active-time :now pel-count :2 \
                     pending [[1-0 :now :1]]] [name b seen-time :now active-time :-1 pel-count \
                     :0 pending []]]]]]",
                ),
                (
                    "XINFO STREAM full FULL COUNT",
                    "-ERR unknown subcommand or wrong number of arguments for 'STREAM'. Try \
                     XINFO HELP.",
                ),
                ("XINFO STREAM full FULL COUNT x", NOT_A_NUMBER),
                (
                    "XINFO STREAM full NONSENSE",
                    "-ERR unknown subcommand or wrong number of arguments for 'STREAM'. Try \
                     XINFO HELP.",
                ),
                ("XINFO STREAM full-missing FULL", "-ERR no such key"),
            ],
        );
    });
}

#[test]
fn replies_in_resp3() {
    on_connection(|connection| {
        hello_3(connection);
        add(connection, "resp3", 2);
        run_all(
            connection,
            &[
                ("XGROUP CREATE resp3 g 0", "+OK"),
                ("XPENDING resp3 g", "[:0 _ _ _]"),
                (
                    "XREADGROUP GROUP g a STREAMS resp3 >",
                    "{resp3 [[1-0 [n 1]] [2-0 [n 2]]]}",
                ),
                ("XREADGROUP GROUP g a STREAMS resp3 >", "_"),
                ("XREADGROUP GROUP g a BLOCK 10 STREAMS resp3 >", "_"),
                ("XDEL resp3 1-0", ":1"),
                (
                    "XREADGROUP GROUP g a STREAMS resp3 0",
                    "{resp3 [[1-0 _] [2-0 [n 2]]]}",
                ),
                ("XPENDING resp3 g", "[:2 1-0 2-0 [[a 2]]]"),
                ("XPENDING resp3 g - + 10", "[[1-0 a :0~ :1] [2-0 a :0~ :2]]"),
                (
                    "XINFO GROUPS resp3",
                    "[{name g consumers :1 pending :2 last-delivered-id 2-0 entries-read :2 lag \
                     :0}]",
                ),
                (
                    "XINFO CONSUMERS resp3 g",
                    "[{name a pending :2 idle :0~ inactive :0~}]",
                ),
                (
                    "XINFO STREAM resp3 FULL",
                    "{length :1 radix-tree-keys :0~ radix-tree-nodes :0~ last-generated-id 2-0 \
                     max-deleted-entry-id 1-0 entries-added :2 recorded-first-entry-id 2-0 \
                     entries [[2-0 [n 2]]] groups [{name g last-delivered-id 2-0 entries-read :2 \
                     lag :0 pel-count :2 pending [[1-0 a :now :1] [2-0 a :now :2]] consumers \
                     [{name a seen-time :now active-time :now pel-count :2 pending [[1-0 :now \
                     :1] [2-0 :now :2]]}]}]}",
                ),
                ("XAUTOCLAIM resp3 g b 0 0", "[0-0 [[2-0 [n 2]]] [1-0]]"),
                ("XGROUP CREATE resp3 far 1 ENTRIESREAD -1", "+OK"),
                (
                    "XINFO GROUPS resp3",
                    "[{name far consumers :0 pending :0 last-delivered-id 1-0 entries-read _ \
                     lag :1} {name g consumers :2 pending :1 last-delivered-id 2-0 entries-read \
                     :2 lag :0}]",
                ),
            ],
        );
    });
}

#[test]
fn acknowledging_and_deleting() {
    on_connection(|connection| {
        add(connection, "ackdel", 6);
        run_all(
            connection,
            &[
                ("XGROUP CREATE ackdel g 0", "+OK"),
                ("XGROUP CREATE ackdel other 0", "+OK"),
                (
                    "XREADGROUP GROUP g c COUNT 5 STREAMS ackdel >",
                    "[[ackdel [[1-0 [n 1]] [2-0 [n 2]] [3-0 [n 3]] [4-0 [n 4]] [5-0 [n 5]]]]]",
                ),
                (
                    "XREADGROUP GROUP other c COUNT 3 STREAMS ackdel >",
                    "[[ackdel [[1-0 [n 1]] [2-0 [n 2]] [3-0 [n 3]]]]]",
                ),
                ("XACKDEL ackdel g IDS 2 1-0 9-9", "[:1 :-1]"),
                ("XACKDEL ackdel g KEEPREF IDS 1 1-0", "[:-1]"),
                ("XACKDEL ackdel g DELREF IDS 1 2-0", "[:1]"),
                ("XACKDEL ackdel g ACKED IDS 2 3-0 4-0", "[:2 :2]"),
                ("XACKDEL ackdel other ACKED IDS 1 3-0", "[:1]"),
                ("XPENDING ackdel g - + 10", "[[5-0 c :0~ :1]]"),
                ("XPENDING ackdel other - + 10", "[[1-0 c :0~ :1]]"),
                ("XRANGE ackdel - +", "[[4-0 [n 4]] [5-0 [n 5]] [6-0 [n 6]]]"),
                ("XACKDEL ackdel missing IDS 1 5-0", "[:-1]"),
                ("XACKDEL ackdel-missing g IDS 2 1-0 2-0", "[:-1 :-1]"),
                ("XACKDEL ackdel g IDS 2 1-0", SYNTAX),
                (
                    "XACKDEL ackdel g IDS 0 1-0",
                    "-ERR Number of IDs must be a positive integer",
                ),
                ("XACKDEL ackdel g IDS 1 x", NOT_AN_ID),
                ("XACKDEL ackdel g NONSENSE IDS 1 1-0", SYNTAX),
                (
                    "XACKDEL ackdel g IDS 1",
                    "-ERR wrong number of arguments for 'xackdel' command",
                ),
                ("SET ackdel-text a", "+OK"),
                ("XACKDEL ackdel-text g IDS 1 1-0", WRONG_TYPE),
            ],
        );
    });
}

#[test]
fn deleting_with_references() {
    on_connection(|connection| {
        add(connection, "delex", 6);
        run_all(
            connection,
            &[
                ("XGROUP CREATE delex g 0", "+OK"),
                (
                    "XREADGROUP GROUP g c COUNT 4 STREAMS delex >",
                    "[[delex [[1-0 [n 1]] [2-0 [n 2]] [3-0 [n 3]] [4-0 [n 4]]]]]",
                ),
                ("XDELEX delex IDS 2 1-0 9-9", "[:1 :-1]"),
                ("XDELEX delex KEEPREF IDS 1 2-0", "[:1]"),
                ("XDELEX delex DELREF IDS 2 2-0 3-0", "[:-1 :1]"),
                ("XDELEX delex ACKED IDS 2 4-0 5-0", "[:2 :2]"),
                ("XACK delex g 4-0", ":1"),
                ("xdelex delex acked ids 1 4-0", "[:1]"),
                ("XPENDING delex g - + 10", "[[1-0 c :0~ :1]]"),
                ("XRANGE delex - +", "[[5-0 [n 5]] [6-0 [n 6]]]"),
                ("XTRIM delex MAXLEN 1 ACKED", SYNTAX),
                ("XTRIM delex MAXLEN 0 DELREF", SYNTAX),
                ("XPENDING delex g", "[:1 1-0 1-0 [[c 1]]]"),
                ("XDELEX delex-missing IDS 1 1-0", "[:-1]"),
                ("XDELEX delex IDS 1 1-0 2-0", SYNTAX),
                (
                    "XDELEX delex IDS x 1-0",
                    "-ERR Number of IDs must be a positive integer",
                ),
                (
                    "XDELEX delex IDS 1",
                    "-ERR wrong number of arguments for 'xdelex' command",
                ),
                ("SET delex-text a", "+OK"),
                ("XDELEX delex-text IDS 1 1-0", WRONG_TYPE),
            ],
        );
    });
}

#[test]
fn copies_have_groups_of_their_own() {
    on_connection(|connection| {
        add(connection, "copy", 3);
        run_all(
            connection,
            &[
                ("XGROUP CREATE copy g 0", "+OK"),
                (
                    "XREADGROUP GROUP g a COUNT 2 STREAMS copy >",
                    "[[copy [[1-0 [n 1]] [2-0 [n 2]]]]]",
                ),
                ("COPY copy copy-new", ":1"),
                ("XACK copy g 1-0", ":1"),
                ("XGROUP CREATE copy later 0", "+OK"),
                (
                    "XPENDING copy-new g - + 10",
                    "[[1-0 a :0~ :1] [2-0 a :0~ :1]]",
                ),
                (
                    "XINFO CONSUMERS copy-new g",
                    "[[name a pending :2 idle :0~ inactive :0~]]",
                ),
                (
                    "XREADGROUP GROUP g b STREAMS copy-new >",
                    "[[copy-new [[3-0 [n 3]]]]]",
                ),
                (
                    "XINFO GROUPS copy-new",
                    "[[name g consumers :2 pending :3 last-delivered-id 3-0 entries-read :3 lag \
                     :0]]",
                ),
                (
                    "XINFO GROUPS copy",
                    "[[name g consumers :1 pending :1 last-delivered-id 2-0 entries-read :2 lag \
                     :1] [name later consumers :0 pending :0 last-delivered-id 0-0 entries-read \
                     $-1 lag :3]]",
                ),
                ("RENAME copy-new copy", "+OK"),
                ("XPENDING copy g", "[:3 1-0 3-0 [[a 2] [b 1]]]"),
            ],
        );
    });
}

#[test]
fn watched_streams() {
    on_connections(2, |connections| {
        let [watching, other] = connections else {
            unreachable!()
        };
        add(other, "watch", 3);
        for (line, line_reply, exec_reply) in [
            ("XGROUP CREATE watch g 0", "+OK", "*-1"),
            ("XGROUP CREATE watch g 0", GROUP_EXISTS, "[+PONG]"),
            ("XGROUP SETID watch g 0", "+OK", "*-1"),
            ("XGROUP CREATECONSUMER watch g a", ":1", "*-1"),
            ("XGROUP CREATECONSUMER watch g a", ":0", "[+PONG]"),
            (
                "XREADGROUP GROUP g a COUNT 1 STREAMS watch >",
                "[[watch [[1-0 [n 1]]]]]",
                "*-1",
            ),
            (
                "XREADGROUP GROUP g a STREAMS watch 0",
                "[[watch [[1-0 [n 1]]]]]",
                "*-1",
            ),
            (
                "XREADGROUP GROUP g new STREAMS watch 0",
                "[[watch []]]",
                "*-1",
            ),
            ("XCLAIM watch g b 0 1-0 JUSTID", "[1-0]", "*-1"),
            ("XAUTOCLAIM watch g a 0 0 JUSTID", "[0-0 [1-0] []]", "*-1"),
            ("XPENDING watch g", "[:1 1-0 1-0 [[a 1]]]", "[+PONG]"),
            ("XACK watch g 1-0", ":1", "*-1"),
            ("XACK watch g 1-0", ":0", "[+PONG]"),
            ("XGROUP DELCONSUMER watch g b", ":0", "*-1"),
            ("XGROUP DESTROY watch g", ":1", "*-1"),
            ("XGROUP DESTROY watch g", ":0", "[+PONG]"),
        ] {
            run(watching, "WATCH watch", "+OK");
            run(other, line, line_reply);
            run(watching, "MULTI", "+OK");
            run(watching, "PING", "+QUEUED");
            run(watching, "EXEC", exec_reply);
        }
    });
}

#[test]
fn inside_a_transaction() {
    check(&[
        ("MULTI", "+OK"),
        ("XGROUP CREATE multi g $ MKSTREAM", "+QUEUED"),
        ("XREADGROUP GROUP g c BLOCK 0 STREAMS multi >", "+QUEUED"),
        ("XADD multi 1-0 a 1", "+QUEUED"),
        ("XREADGROUP GROUP g c BLOCK 0 STREAMS multi >", "+QUEUED"),
        ("XREADGROUP GROUP other c STREAMS multi >", "+QUEUED"),
        ("XPENDING multi g", "+QUEUED"),
        ("XACK multi g 1-0", "+QUEUED"),
        (
            "EXEC",
            "[+OK *-1 1-0 [[multi [[1-0 [a 1]]]]] -NOGROUP No such key 'multi' or \
             consumer group 'other' in XREADGROUP with GROUP option [:1 1-0 1-0 [[c 1]]] \
             :1]",
        ),
        ("MULTI", "+OK"),
        (
            "XACK multi g",
            "-ERR wrong number of arguments for 'xack' command",
        ),
        (
            "XGROUP NONSENSE multi",
            "-ERR unknown subcommand 'NONSENSE'. Try XGROUP HELP.",
        ),
        (
            "EXEC",
            "-EXECABORT Transaction discarded because of previous errors.",
        ),
    ]);
}

#[test]
fn words_and_keys_of_the_commands() {
    on_connection(|connection| {
        for (command, numbers) in [
            ("XGROUP", ":-2 :0 :0 :0"),
            ("XGROUP|CREATE", ":-5 :2 :2 :1"),
            ("XGROUP|SETID", ":-5 :2 :2 :1"),
            ("XGROUP|DESTROY", ":4 :2 :2 :1"),
            ("XGROUP|CREATECONSUMER", ":5 :2 :2 :1"),
            ("XGROUP|DELCONSUMER", ":5 :2 :2 :1"),
            ("XREADGROUP", ":-7 :0 :0 :0"),
            ("XACK", ":-4 :1 :1 :1"),
            ("XPENDING", ":-3 :1 :1 :1"),
            ("XCLAIM", ":-6 :1 :1 :1"),
            ("XAUTOCLAIM", ":-6 :1 :1 :1"),
            ("XINFO", ":-2 :0 :0 :0"),
            ("XINFO|GROUPS", ":3 :2 :2 :1"),
            ("XINFO|CONSUMERS", ":4 :2 :2 :1"),
            ("XINFO|STREAM", ":-3 :2 :2 :1"),
            ("XACKDEL", ":-6 :1 :1 :1"),
            ("XDELEX", ":-5 :1 :1 :1"),
        ] {
            send(connection, &format!("COMMAND INFO {command}"));
            let reply = read_reply(connection);
            let words: Vec<_> = reply
                .split(' ')
                .filter(|word| word.starts_with(':'))
                .collect();
            assert_eq!(words[..4].join(" "), numbers, "{command}");
        }
        run(
            connection,
            "COMMAND GETKEYS XREADGROUP GROUP g c STREAMS a b > >",
            "[a b]",
        );
    });
}
