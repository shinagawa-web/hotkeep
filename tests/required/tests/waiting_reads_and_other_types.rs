use std::iter::repeat_n;
use support::{Connection, OK, exchange, request, run, start_server};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ONE: &[u8] = b":1\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const EMPTY_STREAM: (&str, &[u8]) = ("XGROUP CREATE old group $ MKSTREAM", OK);
const OLD_ENTRY: (&str, &[u8]) = ("XADD old 1-1 f v", b"$3\r\n1-1\r\n");
const LATER_ENTRY: (&str, &[u8]) = ("XADD new 9-1 f v", b"$3\r\n9-1\r\n");
const RENAME: (&str, &[u8]) = ("RENAME old new", OK);
const STRING: (&str, &[u8]) = ("SET old text", OK);

type Step<'a> = (&'a str, &'a [u8]);

fn change_at_once(connection: &mut Connection, steps: &[Step]) {
    run(connection, "MULTI", OK);
    for (line, _) in steps {
        run(connection, line, QUEUED);
    }
    let mut replies = format!("*{}\r\n", steps.len()).into_bytes();
    replies.extend(steps.iter().flat_map(|(_, reply)| *reply));
    run(connection, "EXEC", &replies);
}

fn change_one_by_one(connection: &mut Connection, steps: &[Step]) {
    for (line, reply) in steps {
        run(connection, line, reply);
    }
}

fn wait_for_blocked(connection: &mut Connection, count: usize) {
    let wanted = format!("\r\nblocked_clients:{count}\r\n");
    loop {
        connection.send(&request(&[b"INFO", b"clients"]));
        let mut line = Vec::new();
        while !line.ends_with(b"\r\n") {
            line.extend(connection.receive_exactly(1));
        }
        let length: usize = str::from_utf8(&line[1..]).unwrap().trim().parse().unwrap();
        let info = connection.receive_exactly(length + 2);
        if String::from_utf8(info).unwrap().contains(&wanted) {
            return;
        }
    }
}

fn check_refused(
    before: &[Step],
    reads: &[&str],
    change: fn(&mut Connection, &[Step]),
    steps: &[Step],
) {
    let server = start_server();
    let mut other = server.connect("other");
    change_one_by_one(&mut other, before);
    let names = repeat_n("waiting", reads.len());
    let mut waiting: Vec<_> = names.map(|name| server.connect(name)).collect();
    for (connection, streams) in waiting.iter_mut().zip(reads) {
        let line = format!("XREAD BLOCK 0 STREAMS {streams}");
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        connection.send(&request(&words));
    }
    wait_for_blocked(&mut other, reads.len());
    change(&mut other, steps);
    for connection in &mut waiting {
        connection.expect_reply(WRONG_TYPE);
        exchange(connection, &request(&[b"PING"]), b"+PONG\r\n");
    }
    wait_for_blocked(&mut other, 0);
}

const BOTH_ORDERS: [&str; 2] = ["old new $ $", "new old $ $"];

#[test]
fn an_empty_stream_gets_a_new_name_and_a_string_the_old_one() {
    let steps = [RENAME, STRING];
    check_refused(&[EMPTY_STREAM], &BOTH_ORDERS, change_at_once, &steps);
}

#[test]
fn an_empty_stream_gets_a_new_name_and_a_hash_the_old_one() {
    let steps = [RENAME, ("HSET old f v", ONE)];
    check_refused(&[EMPTY_STREAM], &BOTH_ORDERS, change_at_once, &steps);
}

#[test]
fn an_empty_stream_gets_a_new_name_and_a_list_the_old_one() {
    let steps = [RENAME, ("RPUSH old v", ONE)];
    check_refused(&[EMPTY_STREAM], &BOTH_ORDERS, change_at_once, &steps);
}

#[test]
fn a_stream_without_new_entries_replaces_a_stream() {
    let before = [OLD_ENTRY, LATER_ENTRY];
    check_refused(&before, &BOTH_ORDERS, change_at_once, &[RENAME, STRING]);
}

#[test]
fn the_entries_of_the_renamed_stream_are_not_after_the_given_id() {
    let reads = ["old new $ 1-1", "new old 1-1 $"];
    check_refused(&[OLD_ENTRY], &reads, change_at_once, &[RENAME, STRING]);
}

#[test]
fn a_string_is_there_before_an_empty_stream_is_created() {
    let create = ("XGROUP CREATE new group $ MKSTREAM", OK);
    check_refused(&[], &BOTH_ORDERS, change_one_by_one, &[STRING, create]);
}

#[test]
fn a_string_is_there_before_an_empty_stream_is_copied() {
    let before = [("XGROUP CREATE source group $ MKSTREAM", OK)];
    let steps = [STRING, ("COPY source new", ONE)];
    check_refused(&before, &BOTH_ORDERS, change_one_by_one, &steps);
}

#[test]
fn a_string_is_there_before_an_entry_is_added_and_trimmed() {
    let add: Step = ("XADD new MAXLEN 0 9-1 f v", b"$3\r\n9-1\r\n");
    check_refused(&[], &BOTH_ORDERS, change_one_by_one, &[STRING, add]);
}
