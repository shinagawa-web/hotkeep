use support::{Connection, OK, on_connection, request, run};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const BUSY: &[u8] = b"-BUSYKEY Target key name already exists.\r\n";
const DONE: &[u8] = b":1\r\n";
const REFUSED: &[u8] = b":0\r\n";
const OLD: u64 = 1000;
const MIDDLE: u64 = 500;
const MOST_LATE: u64 = 60;

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn dump(connection: &mut Connection) -> Vec<u8> {
    run(connection, "SET {idle}dumped v", OK);
    connection.send(&request(&[b"DUMP", b"{idle}dumped"]));
    let length = receive_line(connection)[1..].parse::<usize>().unwrap();
    let mut dumped = connection.receive_exactly(length + 2);
    dumped.truncate(length);
    dumped
}

fn restore(connection: &mut Connection, key: &str, options: &str, reply: &[u8]) {
    let dumped = dump(connection);
    let mut words = vec![b"RESTORE", key.as_bytes(), b"0", &dumped];
    words.extend(options.split(' ').map(str::as_bytes));
    connection.send(&request(&words));
    connection.expect_reply(reply);
}

fn make_old(connection: &mut Connection, keys: &[&str]) {
    for key in keys {
        restore(connection, key, "REPLACE IDLETIME 1000", OK);
        check_idle(connection, key, OLD);
    }
}

fn check_idle(connection: &mut Connection, key: &str, least: u64) {
    connection.send(&request(&[b"OBJECT", b"IDLETIME", key.as_bytes()]));
    let reply = receive_line(connection);
    let seconds = reply.trim_start_matches(':').parse::<u64>();
    assert!(
        seconds.is_ok_and(|seconds| (least..least + MOST_LATE).contains(&seconds)),
        "the idle time of {key} is {reply:?} and not {least}"
    );
}

fn check_two(name: &str, switch: &str, line: &str, reply: &[u8], idle: [Option<u64>; 2]) {
    let keys = [format!("{{idle}}{name}:a"), format!("{{idle}}{name}:b")];
    let line = line.replace(" A", &format!(" {}", keys[0]));
    let line = line.replace(" B", &format!(" {}", keys[1]));
    on_connection(|connection| {
        make_old(connection, &[&keys[0], &keys[1]]);
        run(connection, &format!("CLIENT NO-TOUCH {switch}"), OK);
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        connection.send(&request(&words));
        connection.expect_reply(reply);
        for (key, idle) in keys.iter().zip(idle) {
            if let Some(idle) = idle {
                check_idle(connection, key, idle);
            }
        }
    });
}

fn check_restore(key: &str, options: &str, reply: &[u8], idle: u64) {
    on_connection(|connection| {
        make_old(connection, &[key]);
        run(connection, "CLIENT NO-TOUCH ON", OK);
        restore(connection, key, options, reply);
        check_idle(connection, key, idle);
    });
}

fn check_other_database(name: &str, switch: &str, line: &str, reply: &[u8], idle: [u64; 2]) {
    on_connection(|connection| {
        for database in ["SELECT 1", "SELECT 0"] {
            run(connection, database, OK);
            make_old(connection, &[name]);
        }
        run(connection, &format!("CLIENT NO-TOUCH {switch}"), OK);
        run(connection, line, reply);
        check_idle(connection, name, idle[0]);
        run(connection, "SELECT 1", OK);
        check_idle(connection, name, idle[1]);
    });
}

#[test]
fn restore_with_an_idle_time_after_no_touch() {
    check_restore("{idle}given", "REPLACE IDLETIME 500", OK, MIDDLE);
}

#[test]
fn restore_without_an_idle_time_after_no_touch() {
    check_restore("{idle}not-given", "REPLACE", OK, 0);
}

#[test]
fn refused_restore_after_no_touch() {
    check_restore("{idle}refused", "IDLETIME 500", BUSY, OLD);
}

#[test]
fn restore_in_a_transaction_after_no_touch() {
    let key = "{idle}queued";
    on_connection(|connection| {
        make_old(connection, &[key]);
        run(connection, "CLIENT NO-TOUCH ON", OK);
        let dumped = dump(connection);
        run(connection, "MULTI", OK);
        let words = [b"RESTORE", key.as_bytes(), b"0", &dumped, b"REPLACE"];
        connection.send(&request(&words));
        connection.expect_reply(QUEUED);
        run(connection, &format!("STRLEN {key}"), QUEUED);
        run(connection, "EXEC", b"*2\r\n+OK\r\n:1\r\n");
        check_idle(connection, key, 0);
    });
}

#[test]
fn rename_after_no_touch() {
    check_two("rename", "ON", "RENAME A B", OK, [None, Some(0)]);
}

#[test]
fn rename_to_the_same_name_after_no_touch() {
    check_two("same", "ON", "RENAME A A", OK, [Some(OLD), Some(OLD)]);
}

#[test]
fn copy_after_no_touch() {
    check_two("copy", "ON", "COPY A B REPLACE", DONE, [Some(OLD), Some(0)]);
}

#[test]
fn refused_copy_after_no_touch() {
    check_two("no-copy", "ON", "COPY A B", REFUSED, [Some(OLD); 2]);
}

#[test]
fn refused_copy() {
    check_two("used-copy", "OFF", "COPY A B", REFUSED, [Some(0); 2]);
}

#[test]
fn refused_renamenx() {
    check_two("renamenx", "OFF", "RENAMENX A B", REFUSED, [Some(0); 2]);
}

#[test]
fn refused_move() {
    check_other_database("idle-1", "OFF", "MOVE idle-1 1", REFUSED, [0; 2]);
}

#[test]
fn refused_move_after_no_touch() {
    check_other_database("idle-2", "ON", "MOVE idle-2 1", REFUSED, [OLD; 2]);
}

#[test]
fn copy_to_another_database_after_no_touch() {
    let line = "COPY idle-3 idle-3 DB 1 REPLACE";
    check_other_database("idle-3", "ON", line, DONE, [OLD, 0]);
}
