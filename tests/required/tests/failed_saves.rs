use std::fs;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, array, request, run, start_server_with};

const PATIENCE: Duration = Duration::from_secs(8);
const PAUSE: Duration = Duration::from_millis(5);
const SETTING: &str = "stop-writes-on-bgsave-error";
const POINTS: &[&str] = &["--save", "3600 1000000"];
const QUEUED: &[u8] = b"+QUEUED\r\n";
const STARTED: &[u8] = b"+Background saving started\r\n";
const REASON: &str = "MISCONF Valkey is configured to save RDB snapshots, but it's currently \
    unable to persist to disk. Commands that may modify the data set are disabled, because this \
    instance is configured to report errors during writes if RDB snapshotting fails \
    (stop-writes-on-bgsave-error option). Please check the Valkey logs for details about the RDB \
    error.";

fn answer(connection: &mut Connection, words: &[&str]) -> String {
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    connection.send(&request(&words));
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let text = String::from_utf8(reply).unwrap();
    let Some(length) = text.strip_prefix('$') else {
        return text;
    };
    let length: usize = length.trim_end().parse().unwrap();
    String::from_utf8(connection.receive_exactly(length + 2)).unwrap()
}

fn ask(connection: &mut Connection, line: &str) -> String {
    answer(connection, &line.split(' ').collect::<Vec<_>>())
}

fn field(connection: &mut Connection, name: &str) -> String {
    let info = ask(connection, "INFO persistence");
    let mut fields = info.lines().filter_map(|line| line.split_once(':'));
    fields.find(|(field, _)| *field == name).unwrap().1.into()
}

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !ready() {
        assert!(Instant::now() < deadline, "waited in vain until {what}");
        sleep(PAUSE);
    }
}

fn places(connection: &mut Connection) -> [PathBuf; 2] {
    connection.send(&request(&[b"CONFIG", b"GET", b"dir"]));
    let mut reply = Vec::new();
    while reply.iter().filter(|byte| **byte == b'\n').count() < 5 {
        reply.extend(connection.receive_exactly(1));
    }
    let reply = String::from_utf8(reply).unwrap();
    let directory = PathBuf::from(reply.lines().last().unwrap());
    ["dump.rdb", "hotkeep.data"].map(|name| directory.join(name))
}

fn break_saves(connection: &mut Connection) {
    for place in places(connection) {
        let _ = fs::remove_file(&place);
        fs::create_dir_all(place.join("full")).unwrap();
    }
}

fn mend_saves(connection: &mut Connection) {
    for place in places(connection) {
        fs::remove_dir_all(place).unwrap();
    }
}

fn save_behind(connection: &mut Connection) {
    run(connection, "BGSAVE", STARTED);
    wait_until("the save has ended", || {
        field(connection, "rdb_bgsave_in_progress") == "0"
    });
}

fn start_broken() -> (OwnServer, Connection) {
    let server = start_server_with(POINTS, &[]);
    let mut connection = server.connect("first: ");
    run(&mut connection, "SET key 1", OK);
    break_saves(&mut connection);
    save_behind(&mut connection);
    assert_eq!(field(&mut connection, "rdb_last_bgsave_status"), "err");
    (server, connection)
}

fn refused(connection: &mut Connection, words: &[&str]) {
    assert_eq!(
        answer(connection, words),
        format!("-{REASON}\r\n"),
        "{words:?}"
    );
}

fn wait_for_end(server: &OwnServer) {
    wait_until("the server has ended", || server.ended().is_some());
    assert!(server.ended().unwrap().success());
}

#[test]
fn writes_are_refused_until_a_save_works() {
    let (_server, mut connection) = start_broken();
    for line in [
        "SET key 2",
        "DEL missing",
        "FLUSHALL",
        "FLUSHDB",
        "BLPOP list 1",
        "SWAPDB 0 1",
        "FUNCTION FLUSH",
        "PING",
    ] {
        refused(&mut connection, &line.split(' ').collect::<Vec<_>>());
    }
    refused(&mut connection, &["EVAL", "#!lua\nreturn 1", "0"]);
    run(&mut connection, "GET key", b"$1\r\n1\r\n");
    run(&mut connection, "PUBLISH channel text", b":0\r\n");
    run(
        &mut connection,
        "SET key",
        b"-ERR wrong number of arguments for 'set' command\r\n",
    );
    mend_saves(&mut connection);
    refused(&mut connection, &["SET", "key", "2"]);
    save_behind(&mut connection);
    assert_eq!(field(&mut connection, "rdb_last_bgsave_status"), "ok");
    run(&mut connection, "SET key 2", OK);
    run(&mut connection, "PING", b"+PONG\r\n");
}

#[test]
fn a_save_in_front_lets_writes_in_again() {
    let (_server, mut connection) = start_broken();
    mend_saves(&mut connection);
    run(&mut connection, "SAVE", OK);
    run(&mut connection, "SET key 2", OK);
}

#[test]
fn a_failed_save_in_front_stops_no_writes() {
    let server = start_server_with(POINTS, &[]);
    let mut connection = server.connect("first: ");
    break_saves(&mut connection);
    assert!(ask(&mut connection, "SAVE").starts_with("-ERR"));
    assert_eq!(field(&mut connection, "rdb_last_bgsave_status"), "ok");
    run(&mut connection, "SET key 1", OK);
}

#[test]
fn a_failed_save_by_itself_stops_writes() {
    let server = start_server_with(&["--save", "1 1"], &[]);
    let mut connection = server.connect("first: ");
    break_saves(&mut connection);
    run(&mut connection, "SET key 1", OK);
    wait_until("a save has failed", || {
        field(&mut connection, "rdb_last_bgsave_status") == "err"
    });
    refused(&mut connection, &["SET", "key", "2"]);
}

#[test]
fn scripts_and_transactions_are_refused_too() {
    let (server, mut connection) = start_broken();
    let script = "return redis.call('set', 'key', '2')";
    let reply = answer(&mut connection, &["EVAL", script, "0"]);
    assert!(reply.starts_with(&format!("-{REASON}")), "{reply}");
    let script = "return redis.pcall('set', 'key', '2').err";
    let reply = answer(&mut connection, &["EVAL", script, "0"]);
    assert_eq!(reply, format!("{REASON}\r\n"));
    run(&mut connection, "MULTI", OK);
    refused(&mut connection, &["SET", "key", "2"]);
    let failed = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
    run(&mut connection, "EXEC", failed);
    run(&mut connection, &format!("CONFIG SET {SETTING} no"), OK);
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "SET key 2", QUEUED);
    let mut other = server.connect("other: ");
    run(&mut other, &format!("CONFIG SET {SETTING} yes"), OK);
    let late = format!("-EXECABORT Transaction discarded because of: {REASON}\r\n");
    run(&mut connection, "EXEC", late.as_bytes());
    run(&mut connection, "GET key", b"$1\r\n1\r\n");
}

#[test]
fn only_with_save_points_and_the_setting() {
    let (_server, mut connection) = start_broken();
    run(
        &mut connection,
        &format!("CONFIG GET {SETTING}"),
        &array(&[SETTING, "yes"]),
    );
    assert_eq!(
        answer(&mut connection, &["CONFIG", "SET", "save", ""]).as_bytes(),
        OK
    );
    run(&mut connection, "SET key 2", OK);
    let points = ["CONFIG", "SET", "save", "3600 1000000"];
    assert_eq!(answer(&mut connection, &points).as_bytes(), OK);
    refused(&mut connection, &["SET", "key", "3"]);
    run(&mut connection, &format!("CONFIG SET {SETTING} no"), OK);
    run(
        &mut connection,
        &format!("CONFIG GET {SETTING}"),
        &array(&[SETTING, "no"]),
    );
    run(&mut connection, "SET key 3", OK);
    let error = format!(
        "-ERR CONFIG SET failed (possibly related to argument '{SETTING}') - \
         argument must be 'yes' or 'no'\r\n"
    );
    run(
        &mut connection,
        &format!("CONFIG SET {SETTING} maybe"),
        error.as_bytes(),
    );
}

#[test]
fn the_setting_is_taken_at_the_start() {
    let arguments = [POINTS, &["--stop-writes-on-bgsave-error", "no"]].concat();
    let server = start_server_with(&arguments, &[]);
    let mut connection = server.connect("first: ");
    break_saves(&mut connection);
    save_behind(&mut connection);
    run(&mut connection, "SET key 1", OK);
}

#[test]
fn shutdown_with_force_ends_without_a_save() {
    let (server, mut connection) = start_broken();
    for line in ["SHUTDOWN", "SHUTDOWN SAVE", "SHUTDOWN NOW"] {
        assert!(ask(&mut connection, line).starts_with("-ERR"), "{line}");
    }
    connection.send(&request(&[b"SHUTDOWN", b"FORCE"]));
    wait_for_end(&server);
}

#[test]
fn flushall_saves_at_once() {
    let server = start_server_with(POINTS, &[]);
    let mut connection = server.connect("first: ");
    let changes = |connection: &mut Connection, wanted: &str| {
        assert_eq!(field(connection, "rdb_changes_since_last_save"), wanted);
    };
    run(&mut connection, "SET key 1", OK);
    run(&mut connection, "SAVE", OK);
    run(&mut connection, "FLUSHDB", OK);
    changes(&mut connection, "1");
    run(&mut connection, "SET key 1", OK);
    run(&mut connection, "FLUSHALL WRONG", b"-ERR syntax error\r\n");
    changes(&mut connection, "2");
    run(&mut connection, "FLUSHALL ASYNC", OK);
    changes(&mut connection, "0");
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "SET key 1", QUEUED);
    run(&mut connection, "FLUSHALL", QUEUED);
    run(&mut connection, "SET key 2", QUEUED);
    run(&mut connection, "EXEC", b"*3\r\n+OK\r\n+OK\r\n+OK\r\n");
    changes(&mut connection, "1");
    run(&mut connection, "SAVE", OK);
    let script = "return redis.call('flushall')";
    assert_eq!(
        answer(&mut connection, &["EVAL", script, "0"]).as_bytes(),
        OK
    );
    changes(&mut connection, "0");
    server.kill();
    server.start_again();
    let mut connection = server.connect("again: ");
    wait_until("the file is loaded", || {
        ask(&mut connection, "DBSIZE") == ":0\r\n"
    });
    assert_eq!(
        answer(&mut connection, &["CONFIG", "SET", "save", ""]).as_bytes(),
        OK
    );
    run(&mut connection, "SET key 1", OK);
    run(&mut connection, "FLUSHALL", OK);
    changes(&mut connection, "2");
}

#[test]
fn flushall_beside_another_save_saves_too() {
    let server = start_server_with(POINTS, &[]);
    let mut connection = server.connect("first: ");
    run(&mut connection, "SET key 1", OK);
    run(&mut connection, "SAVE", OK);
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "BGSAVE", QUEUED);
    run(&mut connection, "FLUSHALL", QUEUED);
    let scheduled = b"*2\r\n+Background saving scheduled\r\n+OK\r\n";
    run(&mut connection, "EXEC", scheduled);
    wait_until("everything is saved", || {
        field(&mut connection, "rdb_changes_since_last_save") == "0"
            && field(&mut connection, "rdb_bgsave_in_progress") == "0"
    });
    server.kill();
    server.start_again();
    let mut connection = server.connect("again: ");
    wait_until("the file is loaded", || {
        ask(&mut connection, "DBSIZE") == ":0\r\n"
    });
}

#[test]
fn flushall_works_when_it_cannot_save() {
    let server = start_server_with(POINTS, &[]);
    let mut connection = server.connect("first: ");
    run(&mut connection, "SET key 1", OK);
    break_saves(&mut connection);
    run(&mut connection, "FLUSHALL", OK);
    run(&mut connection, "DBSIZE", b":0\r\n");
    assert_eq!(field(&mut connection, "rdb_last_bgsave_status"), "ok");
    run(&mut connection, "SET key 1", OK);
}

#[test]
fn a_cancelled_save_changes_no_status() {
    let (_server, mut connection) = start_broken();
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "BGSAVE", QUEUED);
    run(&mut connection, "BGSAVE CANCEL", QUEUED);
    let cancelled = b"*2\r\n+Background saving scheduled\r\n\
        +Scheduled background saving cancelled\r\n";
    run(&mut connection, "EXEC", cancelled);
    refused(&mut connection, &["SET", "key", "2"]);
}
