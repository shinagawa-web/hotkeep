use support::{OK, array, bulk, check, exchange, on_connection, request, run};

type Group<'a> = (&'a str, u32, u32, &'a str, Option<i64>, Option<i64>);

const NEGATIVE_ENTRIES_READ: &[u8] = b"-ERR value for ENTRIESREAD must be positive or -1\r\n";
const NOT_AN_INTEGER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const BELOW_DELETED: &[u8] = b"-ERR The ID specified in XSETID is smaller than current \
      max_deleted_entry_id\r\n";
const BELOW_TOP: &[u8] = b"-ERR The ID specified in XSETID is smaller than the target stream top \
      item\r\n";
const NOTHING: &[u8] = b"*-1\r\n";
const INVALID_ID: &[u8] = b"-ERR Invalid stream ID specified as stream command argument\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const KEY_REQUIRED: &[u8] =
    b"-ERR The XGROUP subcommand requires the key to exist. Note that for CREATE \
      you may want to use the MKSTREAM option to create an empty stream \
      automatically.\r\n";
const WRONG_SETID: &[u8] =
    b"-ERR unknown subcommand or wrong number of arguments for 'SETID'. Try XGROUP \
      HELP.\r\n";

fn check_on(key: &str, steps: &[(&str, &[u8])]) {
    let lines: Vec<_> = steps
        .iter()
        .map(|(line, _)| line.replace("KEY", key))
        .collect();
    let steps: Vec<_> = lines
        .iter()
        .zip(steps)
        .map(|(line, (_, reply))| (line.as_str(), *reply))
        .collect();
    check(&steps);
}

fn number_or_null(number: Option<i64>) -> String {
    number.map_or("$-1\r\n".into(), |number| format!(":{number}\r\n"))
}

fn groups(groups: &[Group]) -> Vec<u8> {
    let mut reply = format!("*{}\r\n", groups.len()).into_bytes();
    for (name, consumers, pending, last, entries_read, lag) in groups {
        reply.extend(b"*12\r\n");
        reply.extend([bulk(b"name"), bulk(name.as_bytes())].concat());
        reply.extend([bulk(b"consumers"), format!(":{consumers}\r\n").into()].concat());
        reply.extend([bulk(b"pending"), format!(":{pending}\r\n").into()].concat());
        reply.extend([bulk(b"last-delivered-id"), bulk(last.as_bytes())].concat());
        reply.extend([bulk(b"entries-read"), number_or_null(*entries_read).into()].concat());
        reply.extend([bulk(b"lag"), number_or_null(*lag).into()].concat());
    }
    reply
}

fn entries(ids: &[&str]) -> Vec<u8> {
    let mut reply = format!("*{}\r\n", ids.len()).into_bytes();
    for id in ids {
        reply.extend([b"*2\r\n", &*bulk(id.as_bytes()), &array(&["a", "1"])].concat());
    }
    reply
}

fn read(key: &str, ids: &[&str]) -> Vec<u8> {
    [b"*1\r\n*2\r\n", &*bulk(key.as_bytes()), &entries(ids)].concat()
}

fn no_group(key: &str) -> Vec<u8> {
    format!("-NOGROUP No such key '{key}' or consumer group 'g'\r\n").into()
}

fn no_reading_group(key: &str) -> Vec<u8> {
    format!(
        "-NOGROUP No such key '{key}' or consumer group 'g' in XREADGROUP \
        with GROUP option\r\n"
    )
    .into()
}

fn no_group_of(key: &str) -> Vec<u8> {
    format!("-NOGROUP No such consumer group 'g' for key name '{key}'\r\n").into()
}

#[test]
fn the_lag_of_an_empty_stream_is_never_below_zero() {
    check_on(
        "the-lag-of-an-empty-stream-is-never-below-zero",
        &[
            ("XGROUP CREATE KEY g 1 MKSTREAM ENTRIESREAD 10", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 0, 0, "1-0", Some(10), Some(0))]),
            ),
            ("XADD KEY 5-* a 1", &bulk(b"5-0")),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 0, 0, "1-0", Some(10), Some(1))]),
            ),
            (
                "XREADGROUP GROUP g c STREAMS KEY >",
                &read("the-lag-of-an-empty-stream-is-never-below-zero", &["5-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 1, "5-0", Some(1), Some(0))]),
            ),
        ],
    );
}

#[test]
fn too_many_entries_read_are_taken_as_given() {
    check_on(
        "too-many-entries-read-are-taken-as-given",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XGROUP CREATE KEY g 1 ENTRIESREAD 10", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 0, 0, "1-0", Some(10), Some(-8))]),
            ),
            ("XADD KEY 3-0 a 1", &bulk(b"3-0")),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 0, 0, "1-0", Some(10), Some(-7))]),
            ),
            ("XGROUP CREATE KEY h 2 ENTRIESREAD 10", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[
                    ("g", 0, 0, "1-0", Some(10), Some(-7)),
                    ("h", 0, 0, "2-0", Some(10), Some(-7)),
                ]),
            ),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read("too-many-entries-read-are-taken-as-given", &["2-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[
                    ("g", 1, 1, "2-0", Some(11), Some(-8)),
                    ("h", 0, 0, "2-0", Some(10), Some(-7)),
                ]),
            ),
        ],
    );
}

#[test]
fn an_emptied_stream_has_no_lag() {
    check_on(
        "an-emptied-stream-has-no-lag",
        &[
            ("XADD KEY 1-* a 1", &bulk(b"1-0")),
            ("XGROUP CREATE KEY g 0", OK),
            (
                "XREADGROUP GROUP g c STREAMS KEY >",
                &read("an-emptied-stream-has-no-lag", &["1-0"]),
            ),
            ("XADD KEY MINID 3-1 3-* a 1", &bulk(b"3-0")),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 1, "1-0", Some(1), Some(0))]),
            ),
            ("XADD KEY 4-0 a 1", &bulk(b"4-0")),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 1, "1-0", Some(1), Some(1))]),
            ),
            (
                "XREADGROUP GROUP g c STREAMS KEY >",
                &read("an-emptied-stream-has-no-lag", &["4-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 2, "4-0", Some(3), Some(0))]),
            ),
        ],
    );
}

#[test]
fn a_stream_emptied_before_it_was_read_has_no_lag() {
    check_on(
        "a-stream-emptied-before-it-was-read-has-no-lag",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XGROUP CREATE KEY g 0", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 0, 0, "0-0", None, Some(2))]),
            ),
            ("XTRIM KEY MAXLEN 0", b":2\r\n"),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 0, 0, "0-0", None, Some(0))]),
            ),
            ("XADD KEY 3-0 a 1", &bulk(b"3-0")),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 0, 0, "0-0", None, Some(1))]),
            ),
            ("XDEL KEY 3-0", b":1\r\n"),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 0, 0, "0-0", None, Some(0))]),
            ),
        ],
    );
}

#[test]
fn the_lag_is_unknown_until_the_last_deleted_entry_is_passed() {
    check_on(
        "the-lag-is-unknown-until-the-last-deleted-entry-is-passed",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XADD KEY 3-0 a 1", &bulk(b"3-0")),
            ("XADD KEY 4-0 a 1", &bulk(b"4-0")),
            ("XGROUP CREATE KEY g 0", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 0, 0, "0-0", None, Some(4))]),
            ),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read(
                    "the-lag-is-unknown-until-the-last-deleted-entry-is-passed",
                    &["1-0"],
                ),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 1, "1-0", Some(1), Some(3))]),
            ),
            ("XDEL KEY 3-0", b":1\r\n"),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 1, "1-0", Some(1), None)]),
            ),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read(
                    "the-lag-is-unknown-until-the-last-deleted-entry-is-passed",
                    &["2-0"],
                ),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 2, "2-0", None, None)]),
            ),
            ("XADD KEY 5-0 a 1", &bulk(b"5-0")),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 2, "2-0", None, None)]),
            ),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read(
                    "the-lag-is-unknown-until-the-last-deleted-entry-is-passed",
                    &["4-0"],
                ),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 3, "4-0", None, None)]),
            ),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read(
                    "the-lag-is-unknown-until-the-last-deleted-entry-is-passed",
                    &["5-0"],
                ),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 4, "5-0", Some(5), Some(0))]),
            ),
            ("XADD KEY 6-0 a 1", &bulk(b"6-0")),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 4, "5-0", Some(5), Some(1))]),
            ),
        ],
    );
}

#[test]
fn the_lag_stays_known_after_a_deletion_in_the_part_already_read() {
    check_on(
        "the-lag-stays-known-after-a-deletion-in-the-part-already-read",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XADD KEY 3-0 a 1", &bulk(b"3-0")),
            ("XGROUP CREATE KEY g 0", OK),
            (
                "XREADGROUP GROUP g c COUNT 2 STREAMS KEY >",
                &read(
                    "the-lag-stays-known-after-a-deletion-in-the-part-already-read",
                    &["1-0", "2-0"],
                ),
            ),
            ("XDEL KEY 1-0", b":1\r\n"),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 2, "2-0", Some(2), Some(1))]),
            ),
            ("XDEL KEY 2-0", b":1\r\n"),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 2, "2-0", Some(2), Some(1))]),
            ),
            (
                "XREADGROUP GROUP g c STREAMS KEY >",
                &read(
                    "the-lag-stays-known-after-a-deletion-in-the-part-already-read",
                    &["3-0"],
                ),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 3, "3-0", Some(3), Some(0))]),
            ),
        ],
    );
}

#[test]
fn deleting_the_last_entry_makes_the_lag_unknown() {
    check_on(
        "deleting-the-last-entry-makes-the-lag-unknown",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XADD KEY 3-0 a 1", &bulk(b"3-0")),
            ("XGROUP CREATE KEY g 0", OK),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read("deleting-the-last-entry-makes-the-lag-unknown", &["1-0"]),
            ),
            ("XDEL KEY 3-0", b":1\r\n"),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 1, "1-0", Some(1), None)]),
            ),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read("deleting-the-last-entry-makes-the-lag-unknown", &["2-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 2, "2-0", None, None)]),
            ),
            ("XADD KEY 4-0 a 1", &bulk(b"4-0")),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 2, "2-0", None, None)]),
            ),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read("deleting-the-last-entry-makes-the-lag-unknown", &["4-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 3, "4-0", Some(4), Some(0))]),
            ),
        ],
    );
}

#[test]
fn deleting_the_first_entry_not_read() {
    check_on(
        "deleting-the-first-entry-not-read",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XADD KEY 3-0 a 1", &bulk(b"3-0")),
            ("XGROUP CREATE KEY g 0", OK),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read("deleting-the-first-entry-not-read", &["1-0"]),
            ),
            ("XDEL KEY 2-0", b":1\r\n"),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 1, "1-0", Some(1), None)]),
            ),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read("deleting-the-first-entry-not-read", &["3-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 2, "3-0", Some(3), Some(0))]),
            ),
        ],
    );
}

#[test]
fn trimming_the_part_not_read() {
    check_on(
        "trimming-the-part-not-read",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XADD KEY 3-0 a 1", &bulk(b"3-0")),
            ("XADD KEY 4-0 a 1", &bulk(b"4-0")),
            ("XGROUP CREATE KEY g 0", OK),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read("trimming-the-part-not-read", &["1-0"]),
            ),
            ("XTRIM KEY MAXLEN 2", b":2\r\n"),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 1, "1-0", Some(1), Some(2))]),
            ),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read("trimming-the-part-not-read", &["3-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 2, "3-0", Some(3), Some(1))]),
            ),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read("trimming-the-part-not-read", &["4-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 3, "4-0", Some(4), Some(0))]),
            ),
        ],
    );
}

#[test]
fn trimming_after_a_deletion() {
    check_on(
        "trimming-after-a-deletion",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XADD KEY 3-0 a 1", &bulk(b"3-0")),
            ("XADD KEY 4-0 a 1", &bulk(b"4-0")),
            ("XADD KEY 5-0 a 1", &bulk(b"5-0")),
            ("XGROUP CREATE KEY g 0", OK),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read("trimming-after-a-deletion", &["1-0"]),
            ),
            ("XDEL KEY 3-0", b":1\r\n"),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 1, "1-0", Some(1), None)]),
            ),
            ("XTRIM KEY MINID 4", b":2\r\n"),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 1, "1-0", Some(1), None)]),
            ),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read("trimming-after-a-deletion", &["4-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 2, "4-0", Some(4), Some(1))]),
            ),
        ],
    );
}

#[test]
fn entries_read_after_reading_past_trimmed_entries() {
    check_on(
        "entries-read-after-reading-past-trimmed-entries",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XGROUP CREATE KEY g 0", OK),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read("entries-read-after-reading-past-trimmed-entries", &["1-0"]),
            ),
            ("XADD KEY MAXLEN 1 3-0 a 1", &bulk(b"3-0")),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 1, "1-0", Some(1), Some(1))]),
            ),
            (
                "XREADGROUP GROUP g c STREAMS KEY >",
                &read("entries-read-after-reading-past-trimmed-entries", &["3-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 2, "3-0", Some(3), Some(0))]),
            ),
        ],
    );
}

#[test]
fn trimming_with_minid_the_part_already_read() {
    check_on(
        "trimming-with-minid-the-part-already-read",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XADD KEY 3-0 a 1", &bulk(b"3-0")),
            ("XGROUP CREATE KEY g 0", OK),
            (
                "XREADGROUP GROUP g c COUNT 2 STREAMS KEY >",
                &read("trimming-with-minid-the-part-already-read", &["1-0", "2-0"]),
            ),
            ("XTRIM KEY MINID 3", b":2\r\n"),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 2, "2-0", Some(2), Some(1))]),
            ),
            ("XADD KEY MINID 3 4-0 a 1", &bulk(b"4-0")),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 2, "2-0", Some(2), Some(2))]),
            ),
            (
                "XREADGROUP GROUP g c STREAMS KEY >",
                &read("trimming-with-minid-the-part-already-read", &["3-0", "4-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 4, "4-0", Some(4), Some(0))]),
            ),
        ],
    );
}

#[test]
fn groups_at_the_start_the_end_and_the_middle() {
    check_on(
        "groups-at-the-start-the-end-and-the-middle",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XADD KEY 3-0 a 1", &bulk(b"3-0")),
            ("XGROUP CREATE KEY at-end $", OK),
            ("XGROUP CREATE KEY at-start 0", OK),
            ("XGROUP CREATE KEY middle 2", OK),
            ("XGROUP CREATE KEY middle-known 2 ENTRIESREAD 2", OK),
            ("XGROUP CREATE KEY start-wrong 0 ENTRIESREAD 1", OK),
            ("XGROUP CREATE KEY unknown 1 ENTRIESREAD -1", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[
                    ("at-end", 0, 0, "3-0", None, Some(0)),
                    ("at-start", 0, 0, "0-0", None, Some(3)),
                    ("middle", 0, 0, "2-0", None, None),
                    ("middle-known", 0, 0, "2-0", Some(2), Some(1)),
                    ("start-wrong", 0, 0, "0-0", Some(1), Some(3)),
                    ("unknown", 0, 0, "1-0", None, Some(2)),
                ]),
            ),
            ("XADD KEY 4-0 a 1", &bulk(b"4-0")),
            (
                "XINFO GROUPS KEY",
                &groups(&[
                    ("at-end", 0, 0, "3-0", None, None),
                    ("at-start", 0, 0, "0-0", None, Some(4)),
                    ("middle", 0, 0, "2-0", None, None),
                    ("middle-known", 0, 0, "2-0", Some(2), Some(2)),
                    ("start-wrong", 0, 0, "0-0", Some(1), Some(4)),
                    ("unknown", 0, 0, "1-0", None, Some(3)),
                ]),
            ),
            (
                "XREADGROUP GROUP middle c COUNT 1 STREAMS KEY >",
                &read("groups-at-the-start-the-end-and-the-middle", &["3-0"]),
            ),
            (
                "XREADGROUP GROUP middle-known c COUNT 1 STREAMS KEY >",
                &read("groups-at-the-start-the-end-and-the-middle", &["3-0"]),
            ),
            (
                "XREADGROUP GROUP at-end c COUNT 1 STREAMS KEY >",
                &read("groups-at-the-start-the-end-and-the-middle", &["4-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[
                    ("at-end", 1, 1, "4-0", Some(4), Some(0)),
                    ("at-start", 0, 0, "0-0", None, Some(4)),
                    ("middle", 1, 1, "3-0", None, None),
                    ("middle-known", 1, 1, "3-0", Some(3), Some(1)),
                    ("start-wrong", 0, 0, "0-0", Some(1), Some(4)),
                    ("unknown", 0, 0, "1-0", None, Some(3)),
                ]),
            ),
            (
                "XREADGROUP GROUP middle c COUNT 1 STREAMS KEY >",
                &read("groups-at-the-start-the-end-and-the-middle", &["4-0"]),
            ),
            (
                "XREADGROUP GROUP start-wrong c COUNT 1 STREAMS KEY >",
                &read("groups-at-the-start-the-end-and-the-middle", &["1-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[
                    ("at-end", 1, 1, "4-0", Some(4), Some(0)),
                    ("at-start", 0, 0, "0-0", None, Some(4)),
                    ("middle", 1, 2, "4-0", Some(4), Some(0)),
                    ("middle-known", 1, 1, "3-0", Some(3), Some(1)),
                    ("start-wrong", 1, 1, "1-0", Some(1), Some(3)),
                    ("unknown", 0, 0, "1-0", None, Some(3)),
                ]),
            ),
        ],
    );
}

#[test]
fn groups_created_at_the_first_or_past_the_last_entry() {
    check_on(
        "groups-created-at-the-first-or-past-the-last-entry",
        &[
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XADD KEY 3-0 a 1", &bulk(b"3-0")),
            ("XGROUP CREATE KEY before 1", OK),
            ("XGROUP CREATE KEY first 2", OK),
            ("XGROUP CREATE KEY last 3", OK),
            ("XGROUP CREATE KEY past 9", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[
                    ("before", 0, 0, "1-0", None, Some(2)),
                    ("first", 0, 0, "2-0", None, Some(1)),
                    ("last", 0, 0, "3-0", None, Some(0)),
                    ("past", 0, 0, "9-0", None, None),
                ]),
            ),
            ("XADD KEY 4-0 a 1", &bulk(b"4-0")),
            (
                "XINFO GROUPS KEY",
                &groups(&[
                    ("before", 0, 0, "1-0", None, Some(3)),
                    ("first", 0, 0, "2-0", None, Some(2)),
                    ("last", 0, 0, "3-0", None, None),
                    ("past", 0, 0, "9-0", None, None),
                ]),
            ),
        ],
    );
}

#[test]
fn entries_read_below_minus_one() {
    check_on(
        "entries-read-below-minus-one",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            (
                "XGROUP CREATE KEY g 0 ENTRIESREAD -2",
                NEGATIVE_ENTRIES_READ,
            ),
            ("XGROUP CREATE KEY g 0 ENTRIESREAD x", NOT_AN_INTEGER),
            ("XGROUP CREATE KEY g 0 ENTRIESREAD 0", OK),
            ("XGROUP SETID KEY g 0 ENTRIESREAD -2", NEGATIVE_ENTRIES_READ),
            ("XGROUP SETID KEY g 1 ENTRIESREAD 1", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 0, 0, "1-0", Some(1), Some(0))]),
            ),
            ("XGROUP SETID KEY g 1 ENTRIESREAD -1", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 0, 0, "1-0", None, Some(0))]),
            ),
            ("XGROUP SETID KEY g 0", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 0, 0, "0-0", None, Some(1))]),
            ),
        ],
    );
}

#[test]
fn reading_without_acknowledging_counts_too() {
    check_on(
        "reading-without-acknowledging-counts-too",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XADD KEY 3-0 a 1", &bulk(b"3-0")),
            ("XGROUP CREATE KEY g 0", OK),
            ("XGROUP CREATE KEY h 0", OK),
            (
                "XREADGROUP GROUP g c COUNT 2 NOACK STREAMS KEY >",
                &read("reading-without-acknowledging-counts-too", &["1-0", "2-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[
                    ("g", 1, 0, "2-0", Some(2), Some(1)),
                    ("h", 0, 0, "0-0", None, Some(3)),
                ]),
            ),
            ("XACK KEY g 1-0", b":0\r\n"),
            (
                "XREADGROUP GROUP g c NOACK STREAMS KEY >",
                &read("reading-without-acknowledging-counts-too", &["3-0"]),
            ),
            (
                "XREADGROUP GROUP h c STREAMS KEY >",
                &read(
                    "reading-without-acknowledging-counts-too",
                    &["1-0", "2-0", "3-0"],
                ),
            ),
            ("XACK KEY h 1-0 3-0", b":2\r\n"),
            (
                "XINFO GROUPS KEY",
                &groups(&[
                    ("g", 1, 0, "3-0", Some(3), Some(0)),
                    ("h", 1, 1, "3-0", Some(3), Some(0)),
                ]),
            ),
            (
                "XREADGROUP GROUP h c STREAMS KEY 0",
                &read("reading-without-acknowledging-counts-too", &["2-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[
                    ("g", 1, 0, "3-0", Some(3), Some(0)),
                    ("h", 1, 1, "3-0", Some(3), Some(0)),
                ]),
            ),
        ],
    );
}

#[test]
fn a_group_on_an_empty_stream() {
    check_on(
        "a-group-on-an-empty-stream",
        &[
            ("XGROUP CREATE KEY g $ MKSTREAM", OK),
            ("XGROUP CREATE KEY h 0", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[
                    ("g", 0, 0, "0-0", None, Some(0)),
                    ("h", 0, 0, "0-0", None, Some(0)),
                ]),
            ),
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            (
                "XINFO GROUPS KEY",
                &groups(&[
                    ("g", 0, 0, "0-0", None, Some(1)),
                    ("h", 0, 0, "0-0", None, Some(1)),
                ]),
            ),
            (
                "XREADGROUP GROUP g c STREAMS KEY >",
                &read("a-group-on-an-empty-stream", &["1-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[
                    ("g", 1, 1, "1-0", Some(1), Some(0)),
                    ("h", 0, 0, "0-0", None, Some(1)),
                ]),
            ),
        ],
    );
}

#[test]
fn xsetid_changes_the_lag() {
    check_on(
        "xsetid-changes-the-lag",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XGROUP CREATE KEY g 0", OK),
            ("XSETID KEY 5-0 ENTRIESADDED 10 MAXDELETEDID 0-0", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 0, 0, "0-0", None, Some(2))]),
            ),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read("xsetid-changes-the-lag", &["1-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 1, "1-0", Some(9), Some(1))]),
            ),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read("xsetid-changes-the-lag", &["2-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 2, "2-0", Some(10), Some(0))]),
            ),
        ],
    );
}

#[test]
fn xsetid_below_an_id_deleted_by_xdel() {
    check_on(
        "xsetid-below-an-id-deleted-by-xdel",
        &[
            ("XADD KEY 2-* a 1", &bulk(b"2-0")),
            ("XDEL KEY 2-0", b":1\r\n"),
            ("XSETID KEY 0", BELOW_DELETED),
            ("XSETID KEY 1-9", BELOW_DELETED),
            ("XSETID KEY 2-0", OK),
            ("XSETID KEY 3-0", OK),
        ],
    );
}

#[test]
fn xsetid_below_an_id_deleted_by_xdelex() {
    check_on(
        "xsetid-below-an-id-deleted-by-xdelex",
        &[
            ("XADD KEY 2-* a 1", &bulk(b"2-0")),
            ("XDELEX KEY IDS 1 2-0", b"*1\r\n:1\r\n"),
            ("XSETID KEY 0", BELOW_DELETED),
            ("XSETID KEY 1-9", BELOW_DELETED),
            ("XSETID KEY 2-0", OK),
        ],
    );
}

#[test]
fn xsetid_below_an_id_deleted_by_xackdel() {
    check_on(
        "xsetid-below-an-id-deleted-by-xackdel",
        &[
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XGROUP CREATE KEY g 0", OK),
            (
                "XREADGROUP GROUP g c STREAMS KEY >",
                &read("xsetid-below-an-id-deleted-by-xackdel", &["2-0"]),
            ),
            ("XACKDEL KEY g IDS 1 2-0", b"*1\r\n:1\r\n"),
            ("XSETID KEY 0", BELOW_DELETED),
            ("XSETID KEY 2-0", OK),
        ],
    );
}

#[test]
fn xsetid_below_the_largest_entry() {
    check_on(
        "xsetid-below-the-largest-entry",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 3-0 a 1", &bulk(b"3-0")),
            ("XDEL KEY 1-0", b":1\r\n"),
            ("XSETID KEY 0", BELOW_DELETED),
            ("XSETID KEY 2", BELOW_TOP),
            ("XSETID KEY 3", OK),
        ],
    );
}

#[test]
fn xsetid_after_a_trim() {
    check_on(
        "xsetid-after-a-trim",
        &[
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XTRIM KEY MAXLEN 0", b":1\r\n"),
            ("XSETID KEY 0", OK),
        ],
    );
}

#[test]
fn the_lag_after_xdelex_and_xackdel() {
    check_on(
        "the-lag-after-xdelex-and-xackdel",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XADD KEY 3-0 a 1", &bulk(b"3-0")),
            ("XGROUP CREATE KEY g 0", OK),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read("the-lag-after-xdelex-and-xackdel", &["1-0"]),
            ),
            ("XACKDEL KEY g IDS 1 1-0", b"*1\r\n:1\r\n"),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 0, "1-0", Some(1), Some(2))]),
            ),
            ("XDELEX KEY IDS 1 3-0", b"*1\r\n:1\r\n"),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 0, "1-0", Some(1), None)]),
            ),
        ],
    );
}

#[test]
fn xdelex_acked_with_a_trimmed_entry_still_pending() {
    check_on(
        "xdelex-acked-with-a-trimmed-entry-still-pending",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XGROUP CREATE KEY g 0", OK),
            (
                "XREADGROUP GROUP g c STREAMS KEY >",
                &read(
                    "xdelex-acked-with-a-trimmed-entry-still-pending",
                    &["1-0", "2-0"],
                ),
            ),
            ("XTRIM KEY MINID 2", b":1\r\n"),
            ("XDELEX KEY ACKED IDS 1 1-0", b"*1\r\n:2\r\n"),
            (
                "XDELEX KEY ACKED IDS 3 1-0 2-0 7-0",
                b"*3\r\n:2\r\n:2\r\n:-1\r\n",
            ),
            ("XACK KEY g 1-0", b":1\r\n"),
            ("XDELEX KEY ACKED IDS 1 1-0", b"*1\r\n:-1\r\n"),
            ("XACK KEY g 2-0", b":1\r\n"),
            ("XDELEX KEY ACKED IDS 1 2-0", b"*1\r\n:1\r\n"),
        ],
    );
}

#[test]
fn other_xdelex_options_with_a_trimmed_entry_still_pending() {
    check_on(
        "other-xdelex-options-with-a-trimmed-entry-still-pending",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XGROUP CREATE KEY g 0", OK),
            (
                "XREADGROUP GROUP g c STREAMS KEY >",
                &read(
                    "other-xdelex-options-with-a-trimmed-entry-still-pending",
                    &["1-0", "2-0"],
                ),
            ),
            ("XTRIM KEY MINID 2", b":1\r\n"),
            ("XDELEX KEY KEEPREF IDS 1 1-0", b"*1\r\n:-1\r\n"),
            (
                "XPENDING KEY g",
                b"*4\r\n:2\r\n$3\r\n1-0\r\n$3\r\n2-0\r\n*1\r\n*2\r\n$1\r\nc\r\n$1\r\n2\r\n",
            ),
            ("XDELEX KEY DELREF IDS 1 1-0", b"*1\r\n:-1\r\n"),
            (
                "XPENDING KEY g",
                b"*4\r\n:1\r\n$3\r\n2-0\r\n$3\r\n2-0\r\n*1\r\n*2\r\n$1\r\nc\r\n$1\r\n1\r\n",
            ),
        ],
    );
}

#[test]
fn xackdel_acked_with_a_trimmed_entry_pending_in_two_groups() {
    check_on(
        "xackdel-acked-with-a-trimmed-entry-pending-in-two-groups",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XGROUP CREATE KEY g 0", OK),
            ("XGROUP CREATE KEY h 0", OK),
            (
                "XREADGROUP GROUP g c STREAMS KEY >",
                &read(
                    "xackdel-acked-with-a-trimmed-entry-pending-in-two-groups",
                    &["1-0"],
                ),
            ),
            (
                "XREADGROUP GROUP h c STREAMS KEY >",
                &read(
                    "xackdel-acked-with-a-trimmed-entry-pending-in-two-groups",
                    &["1-0"],
                ),
            ),
            ("XTRIM KEY MAXLEN 0", b":1\r\n"),
            ("XACKDEL KEY g ACKED IDS 1 1-0", b"*1\r\n:2\r\n"),
            ("XACKDEL KEY h ACKED IDS 1 1-0", b"*1\r\n:1\r\n"),
            ("XACKDEL KEY h ACKED IDS 1 1-0", b"*1\r\n:-1\r\n"),
        ],
    );
}

#[test]
fn setid_with_the_largest_and_smallest_id() {
    check_on(
        "setid-with-the-largest-and-smallest-id",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XGROUP CREATE KEY g 0", OK),
            ("XGROUP SETID KEY g +", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[(
                    "g",
                    0,
                    0,
                    "18446744073709551615-18446744073709551615",
                    None,
                    None,
                )]),
            ),
            ("XREADGROUP GROUP g c STREAMS KEY >", NOTHING),
            ("XGROUP SETID KEY g -", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 0, "0-0", None, Some(1))]),
            ),
            ("XGROUP SETID KEY g $", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 0, "1-0", None, Some(0))]),
            ),
        ],
    );
}

#[test]
fn create_with_the_largest_and_smallest_id() {
    check_on(
        "create-with-the-largest-and-smallest-id",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XGROUP CREATE KEY largest +", INVALID_ID),
            ("XGROUP CREATE KEY smallest -", INVALID_ID),
            ("XGROUP CREATE KEY last $", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[("last", 0, 0, "1-0", None, Some(0))]),
            ),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            (
                "XINFO GROUPS KEY",
                &groups(&[("last", 0, 0, "1-0", None, Some(1))]),
            ),
        ],
    );
}

#[test]
fn ids_with_a_plus_sign() {
    check_on(
        "ids-with-a-plus-sign",
        &[
            ("XADD KEY +5 a 1", &bulk(b"5-0")),
            ("XADD KEY 5-+6 a 1", &bulk(b"5-6")),
            (
                "XADD KEY +9223372036854775807 a 1",
                &bulk(b"9223372036854775807-0"),
            ),
            (
                "XRANGE KEY - +",
                &entries(&["5-0", "5-6", "9223372036854775807-0"]),
            ),
            ("XRANGE KEY +5 +5", &entries(&["5-0", "5-6"])),
            ("XDEL KEY +5", b":1\r\n"),
            ("XADD KEY ++7 a 1", INVALID_ID),
            (
                "XADD KEY +9223372036854775808 a 1",
                &bulk(b"9223372036854775808-0"),
            ),
            (
                "XADD KEY +18446744073709551615 a 1",
                &bulk(b"18446744073709551615-0"),
            ),
            (
                "XADD KEY 9223372036854775808 a 1",
                b"-ERR The ID specified in XADD is equal or smaller than the target stream top \
      item\r\n",
            ),
            ("XGROUP CREATE KEY g +3", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 0, 0, "3-0", None, None)]),
            ),
            ("XACK KEY g +5", b":0\r\n"),
            (
                "XRANGE KEY (+5 +",
                &entries(&[
                    "5-6",
                    "9223372036854775807-0",
                    "9223372036854775808-0",
                    "18446744073709551615-0",
                ]),
            ),
        ],
    );
}

#[test]
fn entries_read_is_corrected_when_it_becomes_known() {
    check_on(
        "entries-read-is-corrected-when-it-becomes-known",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XADD KEY 3-0 a 1", &bulk(b"3-0")),
            ("XADD KEY 4-0 a 1", &bulk(b"4-0")),
            ("XGROUP CREATE KEY g 0", OK),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read("entries-read-is-corrected-when-it-becomes-known", &["1-0"]),
            ),
            ("XTRIM KEY MAXLEN 1", b":3\r\n"),
            ("XADD KEY 5-0 a 1", &bulk(b"5-0")),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read("entries-read-is-corrected-when-it-becomes-known", &["4-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 2, "4-0", Some(4), Some(1))]),
            ),
            (
                "XREADGROUP GROUP g c STREAMS KEY >",
                &read("entries-read-is-corrected-when-it-becomes-known", &["5-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 3, "5-0", Some(5), Some(0))]),
            ),
        ],
    );
}

#[test]
fn setid_makes_the_lag_known_or_unknown() {
    check_on(
        "setid-makes-the-lag-known-or-unknown",
        &[
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XADD KEY 2-0 a 1", &bulk(b"2-0")),
            ("XADD KEY 3-0 a 1", &bulk(b"3-0")),
            ("XGROUP CREATE KEY g 0", OK),
            (
                "XREADGROUP GROUP g c COUNT 1 STREAMS KEY >",
                &read("setid-makes-the-lag-known-or-unknown", &["1-0"]),
            ),
            ("XGROUP SETID KEY g 2", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 1, "2-0", None, None)]),
            ),
            ("XGROUP SETID KEY g 2 ENTRIESREAD 2", OK),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 1, "2-0", Some(2), Some(1))]),
            ),
            ("XGROUP SETID KEY g +", OK),
            ("XADD KEY 4-0 a 1", &bulk(b"4-0")),
            (
                "XINFO GROUPS KEY",
                &groups(&[(
                    "g",
                    1,
                    1,
                    "18446744073709551615-18446744073709551615",
                    None,
                    None,
                )]),
            ),
            ("XREADGROUP GROUP g c STREAMS KEY >", NOTHING),
            ("XGROUP SETID KEY g 3 ENTRIESREAD 3", OK),
            (
                "XREADGROUP GROUP g c STREAMS KEY >",
                &read("setid-makes-the-lag-known-or-unknown", &["4-0"]),
            ),
            (
                "XINFO GROUPS KEY",
                &groups(&[("g", 1, 2, "4-0", Some(4), Some(0))]),
            ),
        ],
    );
}

#[test]
fn errors_of_xclaim() {
    check_on(
        "errors-of-xclaim",
        &[
            ("SET KEY-string x", OK),
            (
                "XCLAIM KEY-none g c x 1-0",
                &no_group("errors-of-xclaim-none"),
            ),
            (
                "XCLAIM KEY-none g c 0 bad",
                &no_group("errors-of-xclaim-none"),
            ),
            (
                "XCLAIM KEY-none g c 0 1-0 WRONG",
                &no_group("errors-of-xclaim-none"),
            ),
            (
                "XCLAIM KEY-none g c 0 1-0 IDLE x",
                &no_group("errors-of-xclaim-none"),
            ),
            ("XCLAIM KEY g c 0 1-0", &no_group("errors-of-xclaim")),
            ("XCLAIM KEY g c x 1-0", &no_group("errors-of-xclaim")),
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XCLAIM KEY g c x 1-0", &no_group("errors-of-xclaim")),
            ("XCLAIM KEY g c 0 bad", &no_group("errors-of-xclaim")),
            ("XCLAIM KEY g c 0 1-0 WRONG", &no_group("errors-of-xclaim")),
            ("XGROUP CREATE KEY g 0", OK),
            (
                "XCLAIM KEY g c x bad",
                b"-ERR Invalid min-idle-time argument for XCLAIM\r\n",
            ),
            (
                "XCLAIM KEY g c x 1-0 WRONG",
                b"-ERR Invalid min-idle-time argument for XCLAIM\r\n",
            ),
            (
                "XCLAIM KEY g c 0 bad WRONG",
                b"-ERR Unrecognized XCLAIM option 'bad'\r\n",
            ),
            (
                "XCLAIM KEY g c 0 1-0 bad IDLE x",
                b"-ERR Unrecognized XCLAIM option 'bad'\r\n",
            ),
            (
                "XCLAIM KEY g c 0 1-0 IDLE x",
                b"-ERR Invalid IDLE option argument for XCLAIM\r\n",
            ),
            (
                "XCLAIM KEY g c 0 1-0 IDLE",
                b"-ERR Unrecognized XCLAIM option 'IDLE'\r\n",
            ),
            (
                "XCLAIM KEY g c 0 1-0 WRONG IDLE x",
                b"-ERR Unrecognized XCLAIM option 'WRONG'\r\n",
            ),
            ("XCLAIM KEY g c 0 1-0 LASTID bad", INVALID_ID),
            ("XCLAIM KEY-string g c x bad", WRONG_TYPE),
        ],
    );
}

#[test]
fn errors_of_xautoclaim() {
    check_on(
        "errors-of-xautoclaim",
        &[
            ("SET KEY-string x", OK),
            (
                "XAUTOCLAIM KEY-none g c x 0",
                b"-ERR Invalid min-idle-time argument for XAUTOCLAIM\r\n",
            ),
            ("XAUTOCLAIM KEY-none g c 0 bad", INVALID_ID),
            (
                "XAUTOCLAIM KEY-none g c 0 0 COUNT 0",
                b"-ERR COUNT must be > 0\r\n",
            ),
            ("XAUTOCLAIM KEY-none g c 0 0 WRONG", SYNTAX),
            (
                "XAUTOCLAIM KEY-none g c 0 0",
                &no_group("errors-of-xautoclaim-none"),
            ),
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            (
                "XAUTOCLAIM KEY g c x 0",
                b"-ERR Invalid min-idle-time argument for XAUTOCLAIM\r\n",
            ),
            ("XAUTOCLAIM KEY g c 0 bad", INVALID_ID),
            (
                "XAUTOCLAIM KEY g c 0 0 COUNT 0",
                b"-ERR COUNT must be > 0\r\n",
            ),
            ("XAUTOCLAIM KEY g c 0 0 WRONG", SYNTAX),
            ("XAUTOCLAIM KEY g c 0 0", &no_group("errors-of-xautoclaim")),
            (
                "XAUTOCLAIM KEY g c x bad WRONG",
                b"-ERR Invalid min-idle-time argument for XAUTOCLAIM\r\n",
            ),
            (
                "XAUTOCLAIM KEY-string g c x 0",
                b"-ERR Invalid min-idle-time argument for XAUTOCLAIM\r\n",
            ),
            ("XAUTOCLAIM KEY-string g c 0 0", WRONG_TYPE),
        ],
    );
}

#[test]
fn errors_of_xreadgroup() {
    check_on(
        "errors-of-xreadgroup",
        &[
            ("SET KEY-string x", OK),
            (
                "XREADGROUP GROUP g c STREAMS KEY-none bad",
                &no_reading_group("errors-of-xreadgroup-none"),
            ),
            (
                "XREADGROUP GROUP g c COUNT x STREAMS KEY-none >",
                NOT_AN_INTEGER,
            ),
            (
                "XREADGROUP GROUP g c BLOCK x STREAMS KEY-none >",
                b"-ERR timeout is not an integer or out of range\r\n",
            ),
            (
                "XREADGROUP GROUP g c BLOCK -1 STREAMS KEY-none >",
                b"-ERR timeout is negative\r\n",
            ),
            ("XREADGROUP GROUP g c WRONG STREAMS KEY-none >", SYNTAX),
            (
                "XREADGROUP GROUP g c STREAMS KEY-none $",
                &no_reading_group("errors-of-xreadgroup-none"),
            ),
            (
                "XREADGROUP GROUP g c STREAMS KEY-none +",
                &no_reading_group("errors-of-xreadgroup-none"),
            ),
            (
                "XREADGROUP GROUP g c STREAMS KEY-none",
                b"-ERR wrong number of arguments for 'xreadgroup' command\r\n",
            ),
            (
                "XREADGROUP COUNT 1 STREAMS KEY-none >",
                b"-ERR wrong number of arguments for 'xreadgroup' command\r\n",
            ),
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            (
                "XREADGROUP GROUP g c STREAMS KEY bad",
                &no_reading_group("errors-of-xreadgroup"),
            ),
            (
                "XREADGROUP GROUP g c STREAMS KEY $",
                &no_reading_group("errors-of-xreadgroup"),
            ),
            (
                "XREADGROUP GROUP g c STREAMS KEY +",
                &no_reading_group("errors-of-xreadgroup"),
            ),
            ("XGROUP CREATE KEY g 0", OK),
            ("XREADGROUP GROUP g c STREAMS KEY bad", INVALID_ID),
            (
                "XREADGROUP GROUP g c STREAMS KEY $",
                b"-ERR The $ ID is meaningless in the context of XREADGROUP: you want to read \
      the history of this consumer by specifying a proper ID, or use the > ID to get \
      new messages. The $ ID would just return an empty result set.\r\n",
            ),
            (
                "XREADGROUP GROUP g c STREAMS KEY +",
                b"-ERR The + ID is meaningless in the context of XREADGROUP: you want to read \
      the history of this consumer by specifying a proper ID, or use the > ID to get \
      new messages. The + ID would just return an empty result set.\r\n",
            ),
            (
                "XREADGROUP GROUP g c STREAMS KEY KEY-none bad >",
                INVALID_ID,
            ),
            (
                "XREADGROUP GROUP g c STREAMS KEY-none KEY > bad",
                &no_reading_group("errors-of-xreadgroup-none"),
            ),
            ("XREADGROUP GROUP g c STREAMS KEY-string bad", WRONG_TYPE),
            (
                "XREADGROUP GROUP g c STREAMS KEY-string KEY > bad",
                WRONG_TYPE,
            ),
        ],
    );
}

#[test]
fn errors_of_xack() {
    check_on(
        "errors-of-xack",
        &[
            ("SET KEY-string x", OK),
            ("XACK KEY-none g bad", b":0\r\n"),
            ("XACK KEY-none g 1-0", b":0\r\n"),
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XACK KEY g bad", b":0\r\n"),
            ("XACK KEY g 1-0 bad", b":0\r\n"),
            ("XGROUP CREATE KEY g 0", OK),
            ("XACK KEY g bad", INVALID_ID),
            (
                "XREADGROUP GROUP g c STREAMS KEY >",
                &read("errors-of-xack", &["1-0"]),
            ),
            ("XACK KEY g 1-0 bad", INVALID_ID),
            ("XACK KEY g 1-0", b":1\r\n"),
            ("XACK KEY-string g bad", WRONG_TYPE),
        ],
    );
}

#[test]
fn errors_of_xackdel() {
    check_on(
        "errors-of-xackdel",
        &[
            ("SET KEY-string x", OK),
            ("XACKDEL KEY-none g IDS 1 bad", b"*1\r\n:-1\r\n"),
            ("XACKDEL KEY-none g IDS 2 1-0 bad", b"*2\r\n:-1\r\n:-1\r\n"),
            (
                "XACKDEL KEY-none g IDS 0",
                b"-ERR wrong number of arguments for 'xackdel' command\r\n",
            ),
            (
                "XACKDEL KEY-none g IDS x 1-0",
                b"-ERR Number of IDs must be a positive integer\r\n",
            ),
            ("XACKDEL KEY-none g IDS 2 1-0", SYNTAX),
            ("XACKDEL KEY-none g WRONG IDS 1 1-0", SYNTAX),
            ("XACKDEL KEY-none g IDS 1 1-0", b"*1\r\n:-1\r\n"),
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            ("XACKDEL KEY g IDS 1 bad", b"*1\r\n:-1\r\n"),
            ("XACKDEL KEY g IDS 2 1-0 bad", b"*2\r\n:-1\r\n:-1\r\n"),
            ("XACKDEL KEY g IDS 2 1-0", SYNTAX),
            ("XACKDEL KEY g WRONG IDS 1 1-0", SYNTAX),
            ("XGROUP CREATE KEY g 0", OK),
            ("XACKDEL KEY g IDS 1 bad", INVALID_ID),
            ("XACKDEL KEY g IDS 2 1-0 bad", INVALID_ID),
            ("XDELEX KEY-none IDS 1 bad", b"*1\r\n:-1\r\n"),
            ("XDELEX KEY-none IDS 2 1-0", SYNTAX),
            ("XDELEX KEY-none IDS 2 1-0 2-0", b"*2\r\n:-1\r\n:-1\r\n"),
            ("XACKDEL KEY-string g IDS 1 bad", WRONG_TYPE),
        ],
    );
}

#[test]
fn errors_of_xgroup_setid() {
    check_on(
        "errors-of-xgroup-setid",
        &[
            ("SET KEY-string x", OK),
            ("XGROUP SETID KEY-none g bad", KEY_REQUIRED),
            ("XGROUP SETID KEY-none g 0 ENTRIESREAD x", NOT_AN_INTEGER),
            ("XGROUP SETID KEY-none g 0 WRONG 1", WRONG_SETID),
            ("XGROUP SETID KEY-none g 0", KEY_REQUIRED),
            ("XADD KEY 1-0 a 1", &bulk(b"1-0")),
            (
                "XGROUP SETID KEY g bad",
                &no_group_of("errors-of-xgroup-setid"),
            ),
            ("XGROUP SETID KEY g 0 ENTRIESREAD x", NOT_AN_INTEGER),
            ("XGROUP SETID KEY g 0 ENTRIESREAD -2", NEGATIVE_ENTRIES_READ),
            ("XGROUP SETID KEY g 0 WRONG 1", WRONG_SETID),
            (
                "XGROUP SETID KEY g 0",
                &no_group_of("errors-of-xgroup-setid"),
            ),
            ("XGROUP CREATE KEY g 0", OK),
            ("XGROUP SETID KEY g bad", INVALID_ID),
            ("XGROUP SETID KEY g bad ENTRIESREAD x", NOT_AN_INTEGER),
            ("XGROUP SETID KEY-string g bad", WRONG_TYPE),
        ],
    );
}

#[test]
fn a_long_unknown_option_of_xclaim_is_named_in_the_error() {
    on_connection(|connection| {
        run(connection, "XADD long-option 1-0 a 1", &bulk(b"1-0"));
        run(connection, "XGROUP CREATE long-option g 0", OK);
        for length in [1, 127, 128, 129, 200, 5000] {
            let option = "x".repeat(length);
            let line = format!("XCLAIM long-option g c 0 1-0 {option}");
            let reply = format!("-ERR Unrecognized XCLAIM option '{option}'\r\n");
            run(connection, &line, reply.as_bytes());
        }
    });
}

#[test]
fn an_unknown_option_of_xclaim_is_cut_at_a_zero_byte() {
    on_connection(|connection| {
        run(connection, "XADD zero-byte 1-0 a 1", &bulk(b"1-0"));
        run(connection, "XGROUP CREATE zero-byte g 0", OK);
        let words: [&[u8]; 7] = [
            b"XCLAIM",
            b"zero-byte",
            b"g",
            b"c",
            b"0",
            b"1-0",
            b"a\r\nb\0c",
        ];
        let reply = b"-ERR Unrecognized XCLAIM option 'a  b'\r\n";
        exchange(connection, &request(&words), reply);
    });
}
