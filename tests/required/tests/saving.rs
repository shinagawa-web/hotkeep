use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use support::{Connection, MISSING, OK, OwnServer, array, bulk, request, run, start_server};

const PATIENCE: Duration = Duration::from_secs(5);
const PAUSE: Duration = Duration::from_millis(5);
const STARTED: &[u8] = b"+Background saving started\r\n";
const RUNNING: &[u8] = b"-ERR Background save already in progress\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const MANY: usize = 100_000;

fn words(line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    request(&words)
}

fn receive(connection: &mut Connection) -> Vec<u8> {
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
    let size = str::from_utf8(&reply[1..reply.len() - 2])
        .unwrap()
        .parse::<usize>();
    match (reply[0], size) {
        (b'$', Ok(size)) => reply.extend(connection.receive_exactly(size + 2)),
        (b'*', Ok(size)) => {
            for _ in 0..size {
                reply.extend(receive(connection));
            }
        }
        _ => {}
    }
    reply
}

fn answer(connection: &mut Connection, line: &str) -> Vec<u8> {
    connection.send(&words(line));
    receive(connection)
}

fn field(connection: &mut Connection, section: &str, name: &str) -> String {
    let reply = String::from_utf8(answer(connection, &format!("INFO {section}"))).unwrap();
    let mut fields = reply.lines().filter_map(|line| line.split_once(':'));
    let found = fields.find(|(field, _)| *field == name);
    found
        .unwrap_or_else(|| panic!("no {name} in {reply}"))
        .1
        .into()
}

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !ready() {
        assert!(Instant::now() < deadline, "waited in vain until {what}");
        sleep(PAUSE);
    }
}

fn number(connection: &mut Connection, line: &str) -> u64 {
    let reply = String::from_utf8(answer(connection, line)).unwrap();
    let digits = reply.strip_prefix(':').map(str::trim_end);
    digits
        .and_then(|digits| digits.parse().ok())
        .unwrap_or_else(|| panic!("{line}: received {reply:?}"))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn wait_for_a_later_second(second: u64) {
    let later = UNIX_EPOCH + Duration::from_millis((second + 1) * 1000 + 50);
    wait_until("a later second has begun", || SystemTime::now() >= later);
}

fn wait_until_saved(connection: &mut Connection) {
    wait_until("the save has ended", || {
        field(connection, "persistence", "rdb_bgsave_in_progress") == "0"
    });
}

fn start_after_kill(server: &OwnServer) -> Connection {
    server.start_again();
    let mut connection = server.connect("started again: ");
    wait_until("the keys are loaded", || {
        field(&mut connection, "persistence", "loading") == "0"
    });
    connection
}

fn end_with(server: &OwnServer, line: &str) {
    server.connect("ending: ").send(&words(line));
    wait_until("the server has ended", || server.ended().is_some());
    assert!(server.ended().unwrap().success());
}

fn fill(connection: &mut Connection, value: &str) {
    for first in (0..MANY).step_by(10_000) {
        let mut line = "MSET".to_string();
        for number in first..first + 10_000 {
            line.push_str(&format!(" key:{number} {value}"));
        }
        run(connection, &line, OK);
    }
}

fn saved_files(connection: &mut Connection) -> Vec<PathBuf> {
    let reply = String::from_utf8(answer(connection, "CONFIG GET dir")).unwrap();
    let directory = reply.trim_end().lines().last().unwrap().to_string();
    let files = fs::read_dir(directory).unwrap().map(|file| file.unwrap());
    files
        .filter(|file| file.file_name() != "log" && file.file_type().unwrap().is_file())
        .map(|file| file.path())
        .collect()
}

fn refuses_changed_files(
    server: &OwnServer,
    connection: &mut Connection,
    files: &[PathBuf],
    change: impl Fn(&mut Vec<u8>),
) {
    server.kill();
    let whole: Vec<_> = files.iter().map(|file| fs::read(file).unwrap()).collect();
    for (file, content) in files.iter().zip(&whole) {
        let mut changed = content.clone();
        change(&mut changed);
        fs::write(file, changed).unwrap();
    }
    let _ = catch_unwind(AssertUnwindSafe(|| server.start_again()));
    wait_until("the server has refused the file", || {
        server.ended().is_some()
    });
    let status = server.ended().unwrap();
    assert!(!status.success(), "the server ended without an error");
    for (file, content) in files.iter().zip(&whole) {
        fs::write(file, content).unwrap();
    }
    *connection = start_after_kill(server);
    run(connection, "DBSIZE", b":1000\r\n");
}

#[test]
fn save_and_lastsave() {
    let server = start_server();
    let mut connection = server.connect("");
    let first = number(&mut connection, "LASTSAVE");
    assert!((now() - 5..=now()).contains(&first));
    wait_for_a_later_second(first);
    run(&mut connection, "SET a 1", OK);
    assert_eq!(number(&mut connection, "LASTSAVE"), first);
    let before = now();
    run(&mut connection, "SAVE", OK);
    let last = number(&mut connection, "LASTSAVE");
    assert!(last > first && (before - 1..=now()).contains(&last));
    let wrong = |name| format!("-ERR wrong number of arguments for '{name}' command\r\n");
    run(&mut connection, "SAVE x", wrong("save").as_bytes());
    run(&mut connection, "LASTSAVE x", wrong("lastsave").as_bytes());
}

#[test]
fn save_is_refused_inside_multi() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "MULTI", OK);
    let refused = b"-ERR Command 'save' not allowed inside a transaction\r\n";
    run(&mut connection, "SAVE", refused);
    let aborted = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
    run(&mut connection, "EXEC", aborted);
}

#[test]
fn bgsave_ends_with_a_saved_state() {
    let server = start_server();
    let mut connection = server.connect("");
    let first = number(&mut connection, "LASTSAVE");
    wait_for_a_later_second(first);
    for (line, value) in [("BGSAVE", "one"), ("BGSAVE SCHEDULE", "two")] {
        run(&mut connection, &format!("SET a {value}"), OK);
        run(&mut connection, line, STARTED);
        wait_until_saved(&mut connection);
        assert!(number(&mut connection, "LASTSAVE") > first);
        let status = field(&mut connection, "persistence", "rdb_last_bgsave_status");
        assert_eq!(status, "ok");
        connection = start_after_kill(&server);
        run(&mut connection, "GET a", &bulk(value.as_bytes()));
    }
}

#[test]
fn one_bgsave_at_a_time_and_cancel() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "BGSAVE x", SYNTAX);
    run(&mut connection, "BGSAVE SCHEDULE x", SYNTAX);
    let alone = b"-ERR Cancel cannot be combined with other options\r\n";
    run(&mut connection, "BGSAVE CANCEL SCHEDULE", alone);
    run(&mut connection, "BGSAVE SCHEDULE CANCEL", alone);
    let idle = b"-ERR Background saving is currently not in progress or scheduled\r\n";
    run(&mut connection, "BGSAVE CANCEL", idle);
    fill(&mut connection, "value");
    let lines = [
        "BGSAVE",
        "BGSAVE",
        "BGSAVE SCHEDULE",
        "SAVE",
        "BGSAVE CANCEL",
    ];
    connection.send(&lines.map(words).concat());
    connection.expect_reply(STARTED);
    for _ in 0..3 {
        connection.expect_reply(RUNNING);
    }
    connection.expect_reply(b"+Background saving cancelled\r\n");
    wait_until_saved(&mut connection);
    let mut connection = start_after_kill(&server);
    run(&mut connection, "DBSIZE", b":0\r\n");
}

#[test]
fn information_about_saving() {
    let server = start_server();
    let mut connection = server.connect("");
    let fields = [
        ("loading", "0"),
        ("rdb_changes_since_last_save", "0"),
        ("rdb_bgsave_in_progress", "0"),
        ("rdb_last_bgsave_status", "ok"),
        ("rdb_last_bgsave_time_sec", "-1"),
        ("rdb_current_bgsave_time_sec", "-1"),
        ("aof_enabled", "0"),
        ("aof_rewrite_in_progress", "0"),
        ("aof_last_bgrewrite_status", "ok"),
        ("aof_last_write_status", "ok"),
    ];
    for (name, value) in fields {
        assert_eq!(field(&mut connection, "persistence", name), value, "{name}");
    }
    let changes = "rdb_changes_since_last_save";
    run(&mut connection, "MSET a 1 b 2", OK);
    run(&mut connection, "DEL a", b":1\r\n");
    run(&mut connection, "DEL a", b":0\r\n");
    assert_eq!(field(&mut connection, "persistence", changes), "3");
    run(&mut connection, "SAVE", OK);
    assert_eq!(field(&mut connection, "persistence", changes), "0");
    let last = number(&mut connection, "LASTSAVE").to_string();
    let time = field(&mut connection, "persistence", "rdb_last_save_time");
    assert_eq!(time, last);
}

#[test]
fn every_type_of_every_database_is_there_again() {
    let server = start_server();
    let mut connection = server.connect("");
    let many: Vec<_> = (0..1000).map(|number| number.to_string()).collect();
    let many = many.join(" ");
    let pairs: Vec<_> = (0..1000)
        .map(|number| format!("{number} m{number}"))
        .collect();
    let pairs = pairs.join(" ");
    let binary = request(&[b"SET", b"\0\r\n\xff", b"\xfe\r\n\0"]);
    let writes = [
        "SET text hello".into(),
        "SET number -12".into(),
        "SET empty ".into(),
        "PFADD counted a b c".into(),
        "RPUSH list c a b a".into(),
        format!("RPUSH long-list {many}"),
        "SADD numbers 3 1 2".into(),
        "SADD words x y 1".into(),
        format!("SADD long-set {many}"),
        "ZADD scores 1.5 b -inf a inf d 1.5 c".into(),
        format!("ZADD long-scores {pairs}"),
        "HSET hash f 1 g two".into(),
        format!("HSET long-hash {pairs}"),
        "XADD stream 1-1 f v".into(),
        "XADD stream 2-1 g w".into(),
        "XADD stream 5-1 h x".into(),
        "XDEL stream 5-1".into(),
        "XGROUP CREATE stream group 0".into(),
        "XREADGROUP GROUP group reader COUNT 1 STREAMS stream >".into(),
    ];
    let reads = [
        "DBSIZE",
        "GET text",
        "GET number",
        "GET empty",
        "PFCOUNT counted",
        "LRANGE list 0 -1",
        "LRANGE long-list 0 -1",
        "SORT numbers",
        "SORT words ALPHA",
        "SORT long-set",
        "ZRANGE scores 0 -1 WITHSCORES",
        "ZRANGE long-scores 0 -1 WITHSCORES",
        "HMGET hash f g",
        "HLEN long-hash",
        "HMGET long-hash 0 500 999",
        "XRANGE stream - +",
        "XPENDING stream group",
        "XADD stream 5-1 f v",
    ];
    for database in [0, 1, 15] {
        run(&mut connection, &format!("SELECT {database}"), OK);
        run(&mut connection, &format!("SET database {database}"), OK);
        connection.send(&binary);
        connection.expect_reply(OK);
        for line in &writes {
            let reply = answer(&mut connection, line);
            assert_ne!(reply[0], b'-', "{}", reply.escape_ascii());
        }
    }
    let expected = reads.map(|line| answer(&mut connection, line));
    run(&mut connection, "SAVE", OK);
    let mut connection = start_after_kill(&server);
    for database in [0, 1, 15] {
        run(&mut connection, &format!("SELECT {database}"), OK);
        let value = bulk(database.to_string().as_bytes());
        run(&mut connection, "GET database", &value);
        connection.send(&request(&[b"GET", b"\0\r\n\xff"]));
        connection.expect_reply(&bulk(b"\xfe\r\n\0"));
        for (line, reply) in reads.iter().zip(&expected) {
            run(&mut connection, line, reply);
        }
    }
    run(&mut connection, "SELECT 2", OK);
    run(&mut connection, "DBSIZE", b":0\r\n");
}

#[test]
fn expiry_goes_on_while_the_server_is_away() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "SET stays 1 EX 1000", OK);
    run(&mut connection, "SET forever 1", OK);
    run(&mut connection, "RPUSH list a", b":1\r\n");
    run(&mut connection, "EXPIRE list 2000", b":1\r\n");
    run(&mut connection, "HSET hash a 1 b 2 c 3", b":3\r\n");
    let later = "HEXPIRE hash 1000 FIELDS 1 a";
    run(&mut connection, later, b"*1\r\n:1\r\n");
    run(&mut connection, "SET ends 1 PX 600", OK);
    let soon = "HPEXPIRE hash 600 FIELDS 1 b";
    run(&mut connection, soon, b"*1\r\n:1\r\n");
    let times = [
        "PEXPIRETIME stays",
        "PEXPIRETIME forever",
        "PEXPIRETIME list",
        "HPEXPIRETIME hash FIELDS 2 a c",
    ];
    let expected = times.map(|line| answer(&mut connection, line));
    run(&mut connection, "SAVE", OK);
    server.kill();
    sleep(Duration::from_millis(700));
    let mut connection = start_after_kill(&server);
    run(&mut connection, "GET ends", MISSING);
    run(&mut connection, "DBSIZE", b":4\r\n");
    let fields = b"*3\r\n$1\r\n1\r\n$-1\r\n$1\r\n3\r\n";
    run(&mut connection, "HMGET hash a b c", fields);
    for (line, reply) in times.iter().zip(&expected) {
        run(&mut connection, line, reply);
    }
}

#[test]
fn shutdown_saves_only_when_asked() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "SET a saved", OK);
    end_with(&server, "SHUTDOWN SAVE");
    for line in ["SHUTDOWN NOSAVE", "SHUTDOWN"] {
        let mut connection = start_after_kill(&server);
        run(&mut connection, "GET a", &bulk(b"saved"));
        run(&mut connection, "SET a changed", OK);
        end_with(&server, line);
    }
    let mut connection = start_after_kill(&server);
    run(&mut connection, "GET a", &bulk(b"saved"));
}

#[test]
fn a_killed_server_has_only_what_was_saved() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "SET a 1", OK);
    let mut connection = start_after_kill(&server);
    run(&mut connection, "DBSIZE", b":0\r\n");
    run(&mut connection, "MSET a 1 b 2", OK);
    run(&mut connection, "SAVE", OK);
    run(&mut connection, "SET a 3", OK);
    run(&mut connection, "DEL b", b":1\r\n");
    run(&mut connection, "SET c 4", OK);
    let mut connection = start_after_kill(&server);
    let expected = b"*3\r\n$1\r\n1\r\n$1\r\n2\r\n$-1\r\n";
    run(&mut connection, "MGET a b c", expected);
}

#[test]
fn a_cut_or_damaged_file_stops_the_start() {
    let server = start_server();
    let mut connection = server.connect("");
    for number in 0..1000 {
        run(
            &mut connection,
            &format!("SET key:{number} value:{number}"),
            OK,
        );
    }
    run(&mut connection, "SAVE", OK);
    let files = saved_files(&mut connection);
    assert!(!files.is_empty(), "SAVE has left no file");
    let mut check = |change: fn(&mut Vec<u8>)| {
        refuses_changed_files(&server, &mut connection, &files, change);
    };
    check(|content| content.truncate(content.len() / 2));
    check(|content| content.truncate(content.len() - 1));
    check(|content| {
        let middle = content.len() / 2;
        content[middle] ^= 1;
    });
}

#[test]
fn writes_during_bgsave_are_answered_and_not_saved() {
    let server = start_server();
    let mut connection = server.connect("");
    fill(&mut connection, "old");
    let lines = [
        "BGSAVE",
        "INFO persistence",
        "SET key:0 new",
        "DEL key:1",
        "SET added new",
        "APPEND key:99999 new",
        "MGET key:0 key:1 added key:99999",
    ];
    connection.send(&lines.map(words).concat());
    connection.expect_reply(STARTED);
    let information = String::from_utf8(receive(&mut connection)).unwrap();
    assert!(information.contains("rdb_bgsave_in_progress:1\r\n"));
    connection.expect_reply(&[OK, b":1\r\n", OK, b":6\r\n"].concat());
    let expected = b"*4\r\n$3\r\nnew\r\n$-1\r\n$3\r\nnew\r\n$6\r\noldnew\r\n";
    connection.expect_reply(expected);
    wait_until_saved(&mut connection);
    let mut connection = start_after_kill(&server);
    run(&mut connection, "DBSIZE", format!(":{MANY}\r\n").as_bytes());
    let expected = array(&["old", "old", "old"]);
    run(&mut connection, "MGET key:0 key:1 key:99999", &expected);
    run(&mut connection, "EXISTS added", b":0\r\n");
}

#[test]
fn bgrewriteaof_without_an_append_only_file() {
    let server = start_server();
    let mut connection = server.connect("");
    let started = b"+Background append only file rewriting started\r\n";
    run(&mut connection, "BGREWRITEAOF", started);
    let wrong = b"-ERR wrong number of arguments for 'bgrewriteaof' command\r\n";
    run(&mut connection, "BGREWRITEAOF x", wrong);
    assert_eq!(field(&mut connection, "persistence", "aof_enabled"), "0");
}
