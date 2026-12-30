use support::{Connection, OwnServer, request, run, start_server};

const ONE: &str = "#!lua~name=one\nserver.register_function('one',function()end)";
const TWO: &str = "#!lua~name=two\nserver.register_function('two',function()end)";

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn read_bulk(connection: &mut Connection) -> Vec<u8> {
    let length = read_line(connection)[1..].parse::<usize>().unwrap();
    let mut text = connection.receive_exactly(length + 2);
    text.truncate(length);
    text
}

fn skip_reply(connection: &mut Connection) {
    let line = read_line(connection);
    let length = line[1..].parse::<usize>();
    match (&line[..1], length) {
        ("$", Ok(length)) => drop(connection.receive_exactly(length + 2)),
        ("*", Ok(length)) => (0..length).for_each(|_| skip_reply(connection)),
        ("-", _) => panic!("an error: {line}"),
        _ => {}
    }
}

fn send(connection: &mut Connection, line: &str) {
    let words: Vec<_> = line.split(' ').map(|word| word.replace('~', " ")).collect();
    let words: Vec<_> = words.iter().map(String::as_bytes).collect();
    connection.send(&request(&words));
}

fn count_changes(connection: &mut Connection) -> i64 {
    send(connection, "INFO persistence");
    let text = String::from_utf8(read_bulk(connection)).unwrap();
    let mut lines = text.lines();
    let count = lines.find_map(|line| line.strip_prefix("rdb_changes_since_last_save:"));
    count.unwrap().parse().unwrap()
}

fn check_steps(connection: &mut Connection, steps: &[(&str, i64)]) {
    for (line, wanted) in steps {
        let before = count_changes(connection);
        send(connection, line);
        skip_reply(connection);
        let changes = count_changes(connection) - before;
        assert_eq!(changes, *wanted, "changes of {line}");
    }
}

fn check_changes(steps: &[(&str, i64)]) {
    let server = start_server();
    check_steps(&mut server.connect(""), steps);
}

fn start_with_groups(entries: usize) -> (OwnServer, Connection) {
    let server = start_server();
    let mut connection = server.connect("");
    for number in 1..=entries {
        send(&mut connection, &format!("XADD s {number}-1 a 1"));
        skip_reply(&mut connection);
    }
    run(&mut connection, "XGROUP CREATE s g 0", b"+OK\r\n");
    run(&mut connection, "XGROUP CREATE s h 0", b"+OK\r\n");
    (server, connection)
}

fn check_groups(entries: usize, steps: &[(&str, i64)]) {
    let (_server, mut connection) = start_with_groups(entries);
    check_steps(&mut connection, steps);
}

#[test]
fn a_new_consumer_and_a_read_of_a_group_are_two_changes() {
    check_groups(
        5,
        &[
            ("XREADGROUP GROUP g a COUNT 1 STREAMS s >", 2),
            ("XREADGROUP GROUP g a COUNT 2 STREAMS s >", 1),
            ("XREADGROUP GROUP g b STREAMS s >", 2),
            ("XREADGROUP GROUP g a STREAMS s >", 0),
            ("XREADGROUP GROUP g c STREAMS s >", 1),
            ("XREADGROUP GROUP g a STREAMS s 0", 1),
            ("XREADGROUP GROUP g a STREAMS s 9", 0),
            ("XREADGROUP GROUP g d STREAMS s 0", 1),
            ("XDEL s 1-1 2-1 3-1", 3),
            ("XREADGROUP GROUP g a STREAMS s 0", 1),
        ],
    );
}

#[test]
fn a_read_without_acknowledgement_is_counted_the_same() {
    check_groups(
        4,
        &[
            ("XREADGROUP GROUP g a COUNT 1 NOACK STREAMS s >", 2),
            ("XREADGROUP GROUP g a NOACK STREAMS s >", 1),
            ("XREADGROUP GROUP g a NOACK STREAMS s >", 0),
            ("XREADGROUP GROUP g b NOACK STREAMS s >", 1),
            ("XGROUP SETID s g 0", 1),
            ("XREADGROUP GROUP g c NOACK STREAMS s >", 2),
        ],
    );
}

#[test]
fn each_stream_of_a_read_is_counted() {
    check_groups(
        2,
        &[
            ("XADD t 1-1 a 1", 1),
            ("XGROUP CREATE t g 0", 1),
            ("XREADGROUP GROUP g a STREAMS s t > >", 4),
            ("XREADGROUP GROUP g a STREAMS s t > >", 0),
            ("XREADGROUP GROUP g a STREAMS s t 0 0", 2),
            ("XREADGROUP GROUP g a BLOCK 10 STREAMS s t > >", 0),
            ("XREADGROUP GROUP g b BLOCK 10 STREAMS s t > >", 2),
        ],
    );
}

#[test]
fn each_acknowledged_entry_is_a_change() {
    check_groups(
        5,
        &[
            ("XREADGROUP GROUP g a STREAMS s >", 2),
            ("XACK s g 9-1", 0),
            ("XACK s g 1-1", 1),
            ("XACK s g 1-1 2-1 3-1 7-7", 2),
            ("XDEL s 4-1", 1),
            ("XACK s g 4-1 5-1", 2),
            ("XACK s nope 5-1", 0),
            ("XACK nope g 5-1", 0),
        ],
    );
}

#[test]
fn each_claimed_entry_is_a_change() {
    check_groups(
        6,
        &[
            ("XREADGROUP GROUP g a COUNT 5 STREAMS s >", 2),
            ("XCLAIM s g a 0 1-1", 1),
            ("XCLAIM s g b 0 1-1", 2),
            ("XCLAIM s g b 0 1-1 2-1 3-1", 3),
            ("XCLAIM s g b 0 1-1 2-1 JUSTID", 2),
            ("XCLAIM s g b 100000 1-1 2-1", 0),
            ("XCLAIM s g c 100000 1-1 2-1", 1),
            ("XCLAIM s g b 0 6-1", 0),
            ("XCLAIM s g b 0 6-1 9-1 FORCE", 1),
            ("XDEL s 1-1 2-1", 2),
            ("XCLAIM s g b 0 1-1", 1),
            ("XCLAIM s g d 0 2-1 3-1", 3),
        ],
    );
}

#[test]
fn a_claim_with_a_last_id_is_one_change_when_it_takes_nothing() {
    check_groups(
        3,
        &[
            ("XREADGROUP GROUP g a STREAMS s >", 2),
            ("XCLAIM s g a 0 9-1 LASTID 10-0", 1),
            ("XCLAIM s g a 0 9-1 LASTID 10-0", 0),
            ("XCLAIM s g b 0 9-1 LASTID 11-0", 2),
            ("XCLAIM s g a 0 1-1 LASTID 12-0", 1),
            ("XCLAIM s g a 0 1-1 2-1 LASTID 13-0", 2),
            ("XCLAIM s g c 0 1-1 LASTID 14-0", 2),
            ("XDEL s 1-1 2-1", 2),
            ("XCLAIM s g a 0 1-1 LASTID 15-0", 1),
            ("XCLAIM s g a 0 2-1 3-1 LASTID 16-0", 2),
        ],
    );
}

#[test]
fn each_entry_claimed_by_a_scan_is_a_change() {
    check_groups(
        5,
        &[
            ("XAUTOCLAIM s g a 0 0", 1),
            ("XAUTOCLAIM s g a 0 0", 0),
            ("XREADGROUP GROUP g a STREAMS s >", 1),
            ("XAUTOCLAIM s g b 0 0 COUNT 1", 2),
            ("XAUTOCLAIM s g b 0 0", 5),
            ("XAUTOCLAIM s g c 0 0 COUNT 2", 3),
            ("XAUTOCLAIM s g b 0 0 JUSTID", 5),
            ("XAUTOCLAIM s g b 100000 0", 0),
            ("XAUTOCLAIM s g d 100000 0", 1),
            ("XDEL s 1-1 2-1", 2),
            ("XAUTOCLAIM s g b 100000 0", 2),
            ("XDEL s 3-1", 1),
            ("XAUTOCLAIM s g e 0 0", 4),
            ("XDEL s 4-1 5-1", 2),
            ("XAUTOCLAIM s g b 0 0", 2),
        ],
    );
}

#[test]
fn an_entry_acknowledged_and_deleted_is_two_changes() {
    check_groups(
        9,
        &[
            ("XREADGROUP GROUP g a COUNT 8 STREAMS s >", 2),
            ("XREADGROUP GROUP h a COUNT 8 STREAMS s >", 2),
            ("XACKDEL s g IDS 1 1-1", 2),
            ("XACKDEL s g IDS 1 1-1", 0),
            ("XACKDEL s g IDS 2 2-1 3-1", 4),
            ("XACKDEL s h IDS 1 2-1", 1),
            ("XACKDEL s g ACKED IDS 1 4-1", 1),
            ("XACKDEL s h ACKED IDS 1 4-1", 2),
            ("XACKDEL s h ACKED IDS 2 4-1 5-1", 1),
            ("XACKDEL s g DELREF IDS 2 5-1 6-1", 5),
            ("XACKDEL s g DELREF IDS 2 5-1 6-1", 0),
            ("XACKDEL s h ACKED IDS 1 7-1", 1),
            ("XACKDEL s g ACKED IDS 3 7-1 8-1 9-1", 3),
            ("XACKDEL s nope IDS 1 9-1", 0),
        ],
    );
}

#[test]
fn each_deleted_reference_is_a_change() {
    check_groups(
        4,
        &[
            ("XREADGROUP GROUP g a COUNT 3 STREAMS s >", 2),
            ("XREADGROUP GROUP h a COUNT 2 STREAMS s >", 2),
            ("XDELEX s ACKED IDS 1 1-1", 0),
            ("XDELEX s IDS 1 1-1", 1),
            ("XDELEX s DELREF IDS 1 1-1", 2),
            ("XDELEX s DELREF IDS 1 1-1", 0),
            ("XDELEX s DELREF IDS 3 2-1 3-1 4-1", 6),
        ],
    );
}

#[test]
fn the_first_count_of_a_changed_log_is_a_change() {
    check_changes(&[
        ("PFADD log a b c", 4),
        ("PFCOUNT log", 1),
        ("PFCOUNT log", 0),
        ("PFADD log a", 0),
        ("PFCOUNT log", 0),
        ("PFADD log d", 1),
        ("PFCOUNT log log", 0),
        ("PFCOUNT log", 1),
        ("PFCOUNT nope", 0),
        ("PFADD empty", 1),
        ("PFCOUNT empty", 1),
        ("PFCOUNT empty", 0),
    ]);
}

#[test]
fn a_merged_or_copied_log_is_counted_as_it_was() {
    check_changes(&[
        ("PFADD log a b c", 4),
        ("PFMERGE to log", 1),
        ("PFCOUNT to", 1),
        ("PFMERGE to log", 1),
        ("PFCOUNT to", 1),
        ("COPY to counted", 1),
        ("PFCOUNT counted", 0),
        ("COPY log other", 1),
        ("PFCOUNT other", 1),
        ("PFCOUNT log", 1),
        ("RENAME log moved", 1),
        ("PFCOUNT moved", 0),
    ]);
}

#[test]
fn the_first_count_of_a_log_ends_a_transaction_that_watches_it() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "PFADD log a b", b":1\r\n");
    for reply in [&b"*-1\r\n"[..], b"*1\r\n+PONG\r\n"] {
        run(&mut connection, "WATCH log", b"+OK\r\n");
        run(&mut connection, "PFCOUNT log", b":2\r\n");
        run(&mut connection, "MULTI", b"+OK\r\n");
        run(&mut connection, "PING", b"+QUEUED\r\n");
        run(&mut connection, "EXEC", reply);
    }
}

#[test]
fn each_change_of_the_functions_is_one_change() {
    check_changes(&[
        ("FUNCTION FLUSH", 1),
        (&format!("FUNCTION LOAD {ONE}"), 1),
        (&format!("FUNCTION LOAD REPLACE {ONE}"), 1),
        (&format!("FUNCTION LOAD {TWO}"), 1),
        ("FUNCTION DELETE one", 1),
        ("FUNCTION LIST", 0),
        ("FUNCTION FLUSH ASYNC", 1),
        ("FUNCTION FLUSH SYNC", 1),
    ]);
}

#[test]
fn restored_functions_are_one_change() {
    let server = start_server();
    let mut connection = server.connect("");
    for text in [ONE, TWO] {
        check_steps(&mut connection, &[(&format!("FUNCTION LOAD {text}"), 1)]);
    }
    send(&mut connection, "FUNCTION DUMP");
    let dump = read_bulk(&mut connection);
    let before = count_changes(&mut connection);
    connection.send(&request(&[b"FUNCTION", b"RESTORE", &dump, b"FLUSH"]));
    connection.expect_reply(b"+OK\r\n");
    assert_eq!(count_changes(&mut connection) - before, 1);
}
