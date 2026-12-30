use std::time::{Duration, Instant};
use support::{Connection, OwnServer, request, start_server};

const LIMIT: Duration = Duration::from_secs(5);
const READ: &str = "XREADGROUP GROUP g two BLOCK 0 STREAMS s >";
const SEPARATORS: [char; 3] = [' ', '[', ']'];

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

fn read_bytes(connection: &mut Connection, length: &str) -> Vec<u8> {
    let length: usize = length.parse().unwrap();
    let mut bytes = connection.receive_exactly(length + 2);
    bytes.truncate(length);
    bytes
}

fn read_reply(connection: &mut Connection) -> String {
    let line = read_line(connection);
    let (kind, rest) = line.split_at(1);
    if rest.starts_with('-') || !["$", "*"].contains(&kind) {
        return line;
    }
    if kind == "$" {
        return String::from_utf8(read_bytes(connection, rest)).unwrap();
    }
    let count: usize = rest.parse().unwrap();
    let values: Vec<_> = (0..count).map(|_| read_reply(connection)).collect();
    format!("[{}]", values.join(" "))
}

fn ask(connection: &mut Connection, line: &str) -> String {
    send(connection, line);
    read_reply(connection)
}

fn run(connection: &mut Connection, line: &str, reply: &str) {
    assert_eq!(ask(connection, line), reply, "the reply to {line}");
}

fn run_all(connection: &mut Connection, steps: &[(&str, &str)]) {
    for (line, reply) in steps {
        run(connection, line, reply);
    }
}

fn receive(connection: &mut Connection, reply: &str) {
    assert_eq!(read_reply(connection), reply, "the reply to a waiting read");
}

fn start(steps: &[(&str, &str)]) -> (OwnServer, Connection) {
    let server = start_server();
    let mut other = server.connect("other: ");
    run_all(&mut other, steps);
    (server, other)
}

fn wait(server: &OwnServer, other: &mut Connection, line: &str, count: usize) -> Connection {
    let mut waiting = server.connect(&format!("waiting {count}: "));
    send(&mut waiting, line);
    let blocked = format!("blocked_clients:{count}\r\n");
    let deadline = Instant::now() + LIMIT;
    while !ask(other, "INFO clients").contains(&blocked) {
        assert!(Instant::now() < deadline, "the client does not wait");
    }
    waiting
}

fn values_after(reply: &str, names: [&str; 2]) -> String {
    let words: Vec<_> = reply.split(SEPARATORS).collect();
    let pairs = words.windows(2).filter(|pair| names.contains(&pair[0]));
    pairs.map(|pair| pair[1]).collect::<Vec<_>>().join(" ")
}

fn expect_unused(connection: &mut Connection, consumers: &[&str]) {
    let unused: Vec<_> = consumers.iter().map(|name| format!("{name} :-1")).collect();
    let unused = unused.join(" ");
    let reply = ask(connection, "XINFO CONSUMERS s g");
    let shown = values_after(&reply, ["name", "inactive"]);
    assert_eq!(shown, unused, "XINFO CONSUMERS");
    let reply = ask(connection, "XINFO STREAM s FULL");
    let shown = values_after(&reply, ["name", "active-time"]);
    assert_eq!(shown, format!("g {unused}"), "XINFO STREAM FULL");
}

fn start_read() -> (OwnServer, Connection) {
    start(&[
        ("XADD s 2-0 a 1", "2-0"),
        ("XGROUP CREATE s g 0", "+OK"),
        ("XREADGROUP GROUP g one STREAMS s >", "[[s [[2-0 [a 1]]]]]"),
    ])
}

#[test]
fn an_earlier_last_id_does_not_wake() {
    for id in ["1-1", "0", "1-1 ENTRIESREAD 0"] {
        let (server, mut other) = start_read();
        let mut waiting = wait(&server, &mut other, READ, 1);
        run(&mut other, &format!("XGROUP SETID s g {id}"), "+OK");
        run(&mut other, "XADD s 3-0 a 2", "3-0");
        receive(&mut waiting, "[[s [[2-0 [a 1]] [3-0 [a 2]]]]]");
        run(&mut other, "XPENDING s g", "[:2 2-0 3-0 [[two 2]]]");
    }
}

#[test]
fn an_earlier_last_id_set_in_a_transaction_does_not_wake() {
    let (server, mut other) = start_read();
    let mut waiting = wait(&server, &mut other, READ, 1);
    run_all(
        &mut other,
        &[
            ("MULTI", "+OK"),
            ("XGROUP SETID s g 1-1", "+QUEUED"),
            ("EXEC", "[+OK]"),
            ("XADD s 3-0 a 2", "3-0"),
        ],
    );
    receive(&mut waiting, "[[s [[2-0 [a 1]] [3-0 [a 2]]]]]");
}

#[test]
fn an_earlier_last_id_wakes_none_of_several_clients() {
    let (server, mut other) = start_read();
    let mut first = wait(&server, &mut other, READ, 1);
    let line = "XREADGROUP GROUP g three BLOCK 0 STREAMS s >";
    let mut second = wait(&server, &mut other, line, 2);
    run(&mut other, "XGROUP SETID s g 1-1", "+OK");
    run(&mut other, "XADD s 3-0 a 2", "3-0");
    receive(&mut first, "[[s [[2-0 [a 1]] [3-0 [a 2]]]]]");
    run(&mut other, "XADD s 4-0 a 3", "4-0");
    receive(&mut second, "[[s [[4-0 [a 3]]]]]");
}

#[test]
fn a_consumer_that_waits_after_an_earlier_last_id_is_not_active() {
    let (server, mut other) = start(&[("XADD s 2-0 a 1", "2-0"), ("XGROUP CREATE s g $", "+OK")]);
    let mut waiting = wait(&server, &mut other, READ, 1);
    expect_unused(&mut other, &["two"]);
    run(&mut other, "XGROUP SETID s g 1-1", "+OK");
    expect_unused(&mut other, &["two"]);
    run(&mut other, "XADD s 3-0 a 2", "3-0");
    receive(&mut waiting, "[[s [[2-0 [a 1]] [3-0 [a 2]]]]]");
}

#[test]
fn a_consumer_woken_with_noack_is_not_active() {
    let (server, mut other) = start(&[("XGROUP CREATE s g $ MKSTREAM", "+OK")]);
    let line = "XREADGROUP GROUP g two BLOCK 0 NOACK STREAMS s >";
    let mut waiting = wait(&server, &mut other, line, 1);
    expect_unused(&mut other, &["two"]);
    run(&mut other, "XADD s 3-0 a 1", "3-0");
    receive(&mut waiting, "[[s [[3-0 [a 1]]]]]");
    expect_unused(&mut other, &["two"]);
}

#[test]
fn a_consumer_that_reads_with_noack_is_not_active() {
    let (_server, mut other) = start(&[
        ("XADD s 2-0 a 1", "2-0"),
        ("XGROUP CREATE s g 0", "+OK"),
        (
            "XREADGROUP GROUP g two NOACK STREAMS s >",
            "[[s [[2-0 [a 1]]]]]",
        ),
    ]);
    expect_unused(&mut other, &["two"]);
}

fn check_replaced(replace: impl FnOnce(&mut Connection)) {
    let (server, mut other) = start(&[
        ("XADD s 2-0 a 1", "2-0"),
        ("XGROUP CREATE s g $", "+OK"),
        ("XADD new 1-0 b 1", "1-0"),
        ("XGROUP CREATE new g $", "+OK"),
        ("SELECT 1", "+OK"),
        ("XADD s 1-0 b 1", "1-0"),
        ("XGROUP CREATE s g $", "+OK"),
        ("SELECT 0", "+OK"),
    ]);
    let mut first = wait(&server, &mut other, READ, 1);
    let line = "XREADGROUP GROUP g three BLOCK 0 STREAMS s >";
    let mut second = wait(&server, &mut other, line, 2);
    replace(&mut other);
    expect_unused(&mut other, &["three", "two"]);
    run(&mut other, "XADD s 3-0 a 2", "3-0");
    receive(&mut first, "[[s [[3-0 [a 2]]]]]");
    run(&mut other, "XADD s 4-0 a 3", "4-0");
    receive(&mut second, "[[s [[4-0 [a 3]]]]]");
}

fn send_restore(connection: &mut Connection) {
    send(connection, "DUMP new");
    let length = read_line(connection);
    let dumped = read_bytes(connection, length.strip_prefix('$').unwrap());
    connection.send(&request(&[b"RESTORE", b"s", b"0", &dumped, b"REPLACE"]));
}

#[test]
fn restore_creates_the_waiting_consumers() {
    check_replaced(|other| {
        send_restore(other);
        assert_eq!(read_reply(other), "+OK");
    });
}

#[test]
fn rename_creates_the_waiting_consumers() {
    check_replaced(|other| run(other, "RENAME new s", "+OK"));
}

#[test]
fn swapdb_creates_the_waiting_consumers() {
    check_replaced(|other| run(other, "SWAPDB 0 1", "+OK"));
}

#[test]
fn copy_creates_the_waiting_consumers() {
    check_replaced(|other| run(other, "COPY new s REPLACE", ":1"));
}

#[test]
fn a_transaction_creates_the_waiting_consumers_at_its_end() {
    check_replaced(|other| {
        run_all(
            other,
            &[
                ("MULTI", "+OK"),
                ("RENAME new s", "+QUEUED"),
                ("XINFO CONSUMERS s g", "+QUEUED"),
                ("EXEC", "[+OK []]"),
            ],
        );
    });
}
