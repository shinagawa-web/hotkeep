use std::net::TcpListener;
use std::sync::{Mutex, PoisonError, RwLock};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, OwnServer, array, bulk, expect_members, request, run,
    start_server_with,
};

fn start_with_all_slots() -> OwnServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    drop(listener);
    let mut arguments = vec!["--cluster-enabled", "yes", "--cluster-port", &port];
    arguments.extend(["--cluster-config-file", "nodes.conf"]);
    let server = start_server_with(&arguments, &[]);
    let mut connection = server.connect("setup: ");
    run(&mut connection, "CLUSTER ADDSLOTSRANGE 0 16383", OK);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !receive_all(&mut connection, "CLUSTER INFO").contains("cluster_state:ok") {
        assert!(Instant::now() < deadline, "the cluster is not ready");
        sleep(Duration::from_millis(10));
    }
    server
}

const CROSSSLOT: &[u8] = b"-CROSSSLOT Keys in request don't hash to the same slot\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NO_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const NO_DATABASE: &[u8] = b"-ERR DB index is out of range\r\n";
const SAME_KEY: &[u8] = b"-ERR source and destination objects are the same\r\n";
const NO_SWAP: &[u8] = b"-ERR SWAPDB is not allowed in cluster mode\r\n";
const NO_SLOT: &[u8] = b"-ERR Invalid slot\r\n";
const NO_SLOT_OR_COUNT: &[u8] = b"-ERR Invalid slot or number of keys\r\n";
const BY_REFUSED: &[u8] = b"-ERR BY option of SORT denied in Cluster mode when keys formed by the pattern may be in different slots.\r\n";
const GET_REFUSED: &[u8] = b"-ERR GET option of SORT denied in Cluster mode when keys formed by the pattern may be in different slots.\r\n";

const COMMANDS: &[(&str, &str, &[u8])] = &[
    ("", "MSET {one}mset v {two}mset2 v", OK),
    (
        "SET {one}mget v",
        "MGET {one}mget {two}mget2",
        b"*2\r\n$1\r\nv\r\n$-1\r\n",
    ),
    ("SET {one}del v", "DEL {one}del {two}del2", b":1\r\n"),
    ("SET {one}rename v", "RENAME {one}rename {two}rename2", OK),
    (
        "SADD {one}smove m",
        "SMOVE {one}smove {two}smove2 m",
        b":1\r\n",
    ),
    ("SET {one}copy v", "COPY {one}copy {two}copy2", b":1\r\n"),
    (
        "RPUSH {one}blpop v",
        "BLPOP {two}blpop2 {one}blpop 0",
        b"*2\r\n$10\r\n{one}blpop\r\n$1\r\nv\r\n",
    ),
    (
        "RPUSH {one}blmpop v",
        "BLMPOP 0 2 {two}blmpop2 {one}blmpop LEFT",
        b"*2\r\n$11\r\n{one}blmpop\r\n*1\r\n$1\r\nv\r\n",
    ),
    (
        "RPUSH {one}lmpop v",
        "LMPOP 2 {two}lmpop2 {one}lmpop LEFT",
        b"*2\r\n$10\r\n{one}lmpop\r\n*1\r\n$1\r\nv\r\n",
    ),
    (
        "ZADD {one}zunion 1 m",
        "ZUNIONSTORE {two}zunion2 1 {one}zunion",
        b":1\r\n",
    ),
    (
        "ZADD {one}zmore 1 m",
        "ZUNIONSTORE {one}zmore2 2 {one}zmore {two}zmore3",
        b":1\r\n",
    ),
    (
        "SADD {one}card m",
        "SINTERCARD 2 {one}card {two}card2",
        b":0\r\n",
    ),
    (
        "RPUSH {one}sort 2 1",
        "SORT {one}sort STORE {two}sort2",
        b":2\r\n",
    ),
    (
        "GEOADD {one}geo 0 0 m",
        "GEORADIUS {one}geo 0 0 1 m STORE {two}geo2",
        b":1\r\n",
    ),
    (
        "GEOADD {one}dist 0 0 m",
        "GEORADIUS {one}dist 0 0 1 m STOREDIST {two}dist2",
        b":1\r\n",
    ),
    (
        "SET {one}bitop v",
        "BITOP NOT {two}bitop2 {one}bitop",
        b":1\r\n",
    ),
    ("PFADD {one}pf m", "PFMERGE {two}pf2 {one}pf", OK),
    (
        "",
        "MSETEX 2 {one}msetex v {two}msetex2 v EX 100",
        b":1\r\n",
    ),
    ("", "WATCH {one}watch {two}watch2", OK),
];

static SERVER: Mutex<Option<OwnServer>> = Mutex::new(None);
static WHOLE_SERVER: RwLock<()> = RwLock::new(());

unsafe extern "C" {
    fn atexit(callback: extern "C" fn()) -> i32;
}

extern "C" fn stop_server() {
    let server = SERVER.lock().unwrap_or_else(PoisonError::into_inner).take();
    drop(server);
}

fn connect(name: &str) -> Connection {
    let mut server = SERVER.lock().unwrap();
    if server.is_none() {
        *server = Some(start_with_all_slots());
        assert_eq!(unsafe { atexit(stop_server) }, 0);
    }
    server.as_ref().unwrap().connect(name)
}

fn on_connection(exchanges: impl FnOnce(&mut Connection)) {
    let _others = WHOLE_SERVER.read().unwrap_or_else(PoisonError::into_inner);
    let mut connection = connect("");
    exchanges(&mut connection);
    connection.expect_nothing_more();
}

fn alone_on_connection(exchanges: impl FnOnce(&mut Connection)) {
    let _alone = WHOLE_SERVER.write().unwrap_or_else(PoisonError::into_inner);
    let mut connection = connect("");
    run(&mut connection, "FLUSHALL", OK);
    exchanges(&mut connection);
    connection.expect_nothing_more();
}

fn run_all(connection: &mut Connection, steps: &[(&str, &[u8])]) {
    for (line, reply) in steps {
        println!("{line}");
        run(connection, line, reply);
    }
}

fn check(steps: &[(&str, &[u8])]) {
    on_connection(|connection| run_all(connection, steps));
}

fn receive_all(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let end = b"end-of-the-reply";
    connection.send(&[request(&words), request(&[b"ECHO", end])].concat());
    let end = bulk(end);
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
    reply.truncate(reply.len() - end.len());
    String::from_utf8(reply).unwrap()
}

fn expect_keys(connection: &mut Connection, line: &str, keys: &[&str]) {
    println!("{line}");
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let start = format!("*{}\r\n", keys.len());
    expect_members(connection, start.as_bytes(), keys);
}

fn expect_scanned(connection: &mut Connection, options: &str, keys: &[&str]) {
    let mut cursor = "0".to_string();
    let mut found = Vec::new();
    loop {
        let reply = receive_all(connection, &format!("SCAN {cursor}{options}"));
        let lines: Vec<_> = reply.split("\r\n").collect();
        found.extend(
            lines[4..]
                .iter()
                .skip(1)
                .step_by(2)
                .map(|key| key.to_string()),
        );
        cursor = lines[2].to_string();
        if cursor == "0" {
            break;
        }
    }
    found.sort();
    found.dedup();
    assert_eq!(found, keys, "SCAN with the options {options:?}");
}

#[test]
fn keys_of_two_slots_are_refused() {
    on_connection(|connection| {
        for (_, line, _) in COMMANDS {
            run_all(connection, &[(line, CROSSSLOT)]);
        }
    });
}

#[test]
fn keys_with_one_tag_are_accepted() {
    on_connection(|connection| {
        for (before, line, reply) in COMMANDS {
            if !before.is_empty() {
                receive_all(connection, before);
            }
            run_all(connection, &[(&line.replace("{two}", "{one}"), reply)]);
        }
    });
}

#[test]
fn sort_with_patterns() {
    check(&[
        ("RPUSH {sort}list 1 2", b":2\r\n"),
        ("MSET {sort}w1 2 {sort}w2 1", OK),
        ("SORT {sort}list BY {sort}w*", &array(&["2", "1"])),
        (
            "SORT {sort}list GET {sort}w* GET #",
            &array(&["2", "1", "1", "2"]),
        ),
        (
            "SORT {sort}list BY {sort}w* GET {sort}w* STORE {sort}to",
            b":2\r\n",
        ),
        ("SORT {sort}list BY nosort", &array(&["1", "2"])),
        ("SORT {sort}list BY {two}w*", BY_REFUSED),
        ("SORT {sort}list BY w*", BY_REFUSED),
        ("SORT {sort}list GET {two}w*", GET_REFUSED),
        ("SORT {sort}list GET w*", GET_REFUSED),
        ("SORT {sort}list BY {sort}w* GET {two}w*", GET_REFUSED),
        ("SORT_RO {sort}list BY {two}w*", BY_REFUSED),
        ("SORT sort BY sort*", BY_REFUSED),
        ("SORT sort BY {sort}w*", b"*0\r\n"),
        ("SORT {sort}list BY {two}w* STORE {two}to", CROSSSLOT),
    ]);
}

#[test]
fn two_slots_come_before_errors_in_the_words() {
    check(&[
        ("SET {one}text v", OK),
        ("SMOVE {one}text {two}text m", CROSSSLOT),
        ("LMPOP 2 {one}text {two}text LEFT", CROSSSLOT),
        ("RENAME {one}none {two}none", CROSSSLOT),
        ("MSET {one}a v {two}b", CROSSSLOT),
        ("LMPOP 2 {one}a {two}b UP", CROSSSLOT),
        ("BLPOP {one}a {two}b text", CROSSSLOT),
        ("BLPOP {one}a {two}b -1", CROSSSLOT),
        ("COPY {one}a {two}b WRONG", CROSSSLOT),
        ("COPY {one}a {two}b DB 1", CROSSSLOT),
        ("SORT {one}a WRONG STORE {two}b", CROSSSLOT),
        ("GEORADIUS {one}a text 0 1 m STORE {two}b", CROSSSLOT),
        ("BITOP WRONG {one}a {two}b", CROSSSLOT),
        ("MSETEX 2 {one}a v {two}b v WRONG", CROSSSLOT),
        ("SINTERCARD 2 {one}a {two}b LIMIT", CROSSSLOT),
        ("ZUNIONSTORE {one}a 1 {two}b WRONG", CROSSSLOT),
    ]);
}

#[test]
fn errors_that_hide_the_keys_come_before_two_slots() {
    let no_keys = b"-ERR numkeys should be greater than 0\r\n";
    check(&[
        (
            "SMOVE {one}a {two}b",
            b"-ERR wrong number of arguments for 'smove' command\r\n",
        ),
        ("SINTERCARD 0 {one}a {two}b", no_keys),
        ("SINTERCARD text {one}a {two}b", no_keys),
        (
            "SINTERCARD 3 {one}a {two}b",
            b"-ERR Number of keys can't be greater than number of args\r\n",
        ),
        ("MSETEX 3 {one}a v {two}b v", SYNTAX),
        (
            "MSETEX 0 {one}a v {two}b v",
            b"-ERR invalid numkeys value or out of range\r\n",
        ),
        ("ZUNIONSTORE {one}a 2 {two}b", SYNTAX),
        (
            "ZUNIONSTORE {one}a 0 {two}b",
            b"-ERR at least 1 input key is needed for 'zunionstore' command\r\n",
        ),
    ]);
}

#[test]
fn present_and_missing_keys_of_a_slot() {
    on_connection(|connection| {
        run_all(
            connection,
            &[
                ("CLUSTER COUNTKEYSINSLOT 12182", b":0\r\n"),
                ("CLUSTER GETKEYSINSLOT 12182 10", b"*0\r\n"),
                ("MSET foo v {foo}1 v {foo}2 v", OK),
                ("CLUSTER COUNTKEYSINSLOT 12182", b":3\r\n"),
                ("CLUSTER GETKEYSINSLOT 12182 0", b"*0\r\n"),
            ],
        );
        let keys = ["foo", "{foo}1", "{foo}2"];
        for count in ["3", "10", "9223372036854775807"] {
            expect_keys(
                connection,
                &format!("CLUSTER GETKEYSINSLOT 12182 {count}"),
                &keys,
            );
        }
        let reply = receive_all(connection, "CLUSTER GETKEYSINSLOT 12182 2");
        assert!(reply.starts_with("*2\r\n"), "received {reply:?}");
        assert_eq!(
            keys.iter()
                .filter(|key| reply.contains(&format!("\r\n{key}\r\n")))
                .count(),
            2
        );
    });
}

#[test]
fn removed_and_expired_keys_leave_their_slot() {
    on_connection(|connection| {
        run_all(
            connection,
            &[
                ("MSET {hello}1 v {hello}2 v {hello}3 v", OK),
                ("DEL {hello}1", b":1\r\n"),
                ("CLUSTER COUNTKEYSINSLOT 866", b":2\r\n"),
                ("UNLINK {hello}2", b":1\r\n"),
                ("CLUSTER GETKEYSINSLOT 866 10", &array(&["{hello}3"])),
                ("PEXPIRE {hello}3 1", b":1\r\n"),
            ],
        );
        sleep(Duration::from_millis(20));
        run_all(
            connection,
            &[
                ("GET {hello}3", MISSING),
                ("CLUSTER COUNTKEYSINSLOT 866", b":0\r\n"),
                ("CLUSTER GETKEYSINSLOT 866 10", b"*0\r\n"),
                ("RPUSH {hello}list v", b":1\r\n"),
                ("CLUSTER COUNTKEYSINSLOT 866", b":1\r\n"),
                ("LPOP {hello}list", b"$1\r\nv\r\n"),
                ("CLUSTER COUNTKEYSINSLOT 866", b":0\r\n"),
            ],
        );
    });
}

#[test]
fn bad_slots_and_counts() {
    check(&[
        ("CLUSTER COUNTKEYSINSLOT 16384", NO_SLOT),
        ("CLUSTER COUNTKEYSINSLOT -1", NO_SLOT),
        ("CLUSTER COUNTKEYSINSLOT text", NO_NUMBER),
        ("CLUSTER COUNTKEYSINSLOT 1.5", NO_NUMBER),
        ("CLUSTER COUNTKEYSINSLOT 01", NO_NUMBER),
        ("CLUSTER COUNTKEYSINSLOT ", NO_NUMBER),
        ("CLUSTER COUNTKEYSINSLOT 99999999999999999999", NO_NUMBER),
        ("CLUSTER GETKEYSINSLOT 16384 1", NO_SLOT_OR_COUNT),
        ("CLUSTER GETKEYSINSLOT -1 1", NO_SLOT_OR_COUNT),
        ("CLUSTER GETKEYSINSLOT 1 -1", NO_SLOT_OR_COUNT),
        ("CLUSTER GETKEYSINSLOT text 1", NO_NUMBER),
        ("CLUSTER GETKEYSINSLOT 1 text", NO_NUMBER),
        ("CLUSTER GETKEYSINSLOT 16384 text", NO_NUMBER),
        ("CLUSTER GETKEYSINSLOT 1 9223372036854775808", NO_NUMBER),
    ]);
}

#[test]
fn renamed_and_copied_keys_in_their_slot() {
    check(&[
        ("SET {bar}1 v", OK),
        ("RENAME {bar}1 {bar}2", OK),
        ("CLUSTER GETKEYSINSLOT 5061 10", &array(&["{bar}2"])),
        ("RENAME {bar}2 {two}bar", CROSSSLOT),
        ("COPY {bar}2 {two}bar", CROSSSLOT),
        ("CLUSTER COUNTKEYSINSLOT 5061", b":1\r\n"),
        ("COPY {bar}2 {bar}3", b":1\r\n"),
        ("CLUSTER COUNTKEYSINSLOT 5061", b":2\r\n"),
        ("COPY {bar}2 {bar}3 REPLACE", b":1\r\n"),
        ("CLUSTER COUNTKEYSINSLOT 5061", b":2\r\n"),
        ("RENAME {bar}2 {bar}3", OK),
        ("CLUSTER GETKEYSINSLOT 5061 10", &array(&["{bar}3"])),
    ]);
}

#[test]
fn flushes_empty_all_slots() {
    alone_on_connection(|connection| {
        for flush in ["FLUSHALL", "FLUSHALL ASYNC", "FLUSHDB", "FLUSHDB SYNC"] {
            run_all(
                connection,
                &[
                    ("SET a v", OK),
                    ("SET b v", OK),
                    ("CLUSTER COUNTKEYSINSLOT 15495", b":1\r\n"),
                    ("CLUSTER COUNTKEYSINSLOT 3300", b":1\r\n"),
                    ("DBSIZE", b":2\r\n"),
                    (flush, OK),
                    ("CLUSTER COUNTKEYSINSLOT 15495", b":0\r\n"),
                    ("CLUSTER GETKEYSINSLOT 3300 10", b"*0\r\n"),
                    ("DBSIZE", b":0\r\n"),
                ],
            );
        }
    });
}

#[test]
fn only_database_0_can_be_used() {
    check(&[
        ("SELECT 0", OK),
        ("SELECT 1", NO_DATABASE),
        ("SELECT text", NO_NUMBER),
        ("SET {base}1 v", OK),
        ("MOVE {base}1 1", NO_DATABASE),
        ("MOVE {base}1 0", SAME_KEY),
        ("MOVE {base}1 text", NO_NUMBER),
        ("COPY {base}1 {base}2 DB 1", NO_DATABASE),
        ("COPY {base}1 {base}2 DB text", NO_NUMBER),
        ("COPY {base}1 {base}2 DB 0", b":1\r\n"),
        ("COPY {base}1 {base}1 DB 0", SAME_KEY),
        ("SWAPDB 0 1", NO_SWAP),
        ("SWAPDB 0 0", NO_SWAP),
        ("SWAPDB text 1", NO_SWAP),
        ("MGET {base}1 {base}2", &array(&["v", "v"])),
        ("MULTI", OK),
        ("SELECT 1", QUEUED),
        ("EXEC", &[b"*1\r\n", NO_DATABASE].concat()),
    ]);
}

#[test]
fn keys_and_scan_find_keys_of_all_slots() {
    alone_on_connection(|connection| {
        run_all(
            connection,
            &[
                ("MSET {tag}1 v {tag}2 v", OK),
                ("SET other1 v", OK),
                ("SET x{tag}1 v", OK),
            ],
        );
        for (pattern, keys) in [
            ("*", ["other1", "x{tag}1", "{tag}1", "{tag}2"].as_slice()),
            ("*1", &["other1", "x{tag}1", "{tag}1"]),
            ("{tag}*", &["{tag}1", "{tag}2"]),
            ("{tag}1", &["{tag}1"]),
            ("*{tag}*", &["x{tag}1", "{tag}1", "{tag}2"]),
            ("{*}1", &["{tag}1"]),
            ("{t?g}2", &["{tag}2"]),
            ("{none}*", &[]),
        ] {
            expect_keys(connection, &format!("KEYS {pattern}"), keys);
            expect_scanned(connection, &format!(" MATCH {pattern}"), keys);
            expect_scanned(connection, &format!(" MATCH {pattern} COUNT 1"), keys);
        }
    });
}

#[test]
fn a_transaction_with_keys_of_two_slots() {
    check(&[
        ("MULTI", OK),
        ("SET {multi}1 v", QUEUED),
        ("SET {two}multi v", QUEUED),
        ("EXEC", CROSSSLOT),
        ("GET {multi}1", MISSING),
        ("GET {two}multi", MISSING),
        ("EXEC", b"-ERR EXEC without MULTI\r\n"),
        ("MULTI", OK),
        ("SET {multi}1 v", QUEUED),
        ("GET {multi}1", QUEUED),
        ("EXEC", b"*2\r\n+OK\r\n$1\r\nv\r\n"),
    ]);
}

#[test]
fn a_command_with_two_slots_aborts_the_transaction() {
    for line in [
        "MSET {abort}1 v {two}abort v",
        "BLPOP {abort}1 {two}abort 0",
    ] {
        check(&[
            ("MULTI", OK),
            ("SET {abort}2 v", QUEUED),
            (line, CROSSSLOT),
            ("EXEC", ABORTED),
            ("GET {abort}2", MISSING),
        ]);
    }
}

#[test]
fn watched_keys_of_two_slots() {
    check(&[
        ("WATCH {watch}1", OK),
        ("WATCH {two}watched", OK),
        ("MULTI", OK),
        ("SET {third}watched v", QUEUED),
        ("EXEC", b"*1\r\n+OK\r\n"),
        ("WATCH {watch}1", OK),
        ("WATCH {two}watched", OK),
        ("SET {two}watched v", OK),
        ("MULTI", OK),
        ("PING", QUEUED),
        ("EXEC", b"*-1\r\n"),
        ("WATCH {watch}1 {two}watched", CROSSSLOT),
        ("SET {watch}1 v", OK),
        ("MULTI", OK),
        ("PING", QUEUED),
        ("EXEC", b"*1\r\n+PONG\r\n"),
    ]);
}

#[test]
fn a_changed_watched_key_and_two_slots() {
    check(&[
        ("WATCH {changed}1", OK),
        ("SET {changed}1 v", OK),
        ("MULTI", OK),
        ("SET {changed}2 v", QUEUED),
        ("SET {two}changed v", QUEUED),
        ("EXEC", b"*-1\r\n"),
        ("GET {changed}2", MISSING),
        ("MULTI", OK),
        ("PING", QUEUED),
        ("EXEC", b"*1\r\n+PONG\r\n"),
    ]);
}

#[test]
fn blocking_commands_within_one_slot() {
    on_connection(|connection| {
        let mut other = connect("other: ");
        for (line, reply) in [
            (
                "BLPOP {wait}1 {wait}2 0",
                b"*2\r\n$7\r\n{wait}2\r\n$1\r\nv\r\n".as_slice(),
            ),
            (
                "BLMPOP 0 2 {wait}1 {wait}2 LEFT",
                b"*2\r\n$7\r\n{wait}2\r\n*1\r\n$1\r\nv\r\n",
            ),
            ("BLMOVE {wait}2 {wait}3 LEFT LEFT 0", b"$1\r\nv\r\n"),
        ] {
            println!("{line}");
            let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
            connection.send(&request(&words));
            connection.expect_nothing_more();
            run(&mut other, "RPUSH {wait}2 v", b":1\r\n");
            connection.expect_reply(reply);
        }
        run_all(
            connection,
            &[
                ("LRANGE {wait}3 0 -1", &array(&["v"])),
                ("BLPOP {wait}1 {wait}2 0.01", b"*-1\r\n"),
                ("BLMOVE {wait}3 {two}wait LEFT LEFT 0", CROSSSLOT),
            ],
        );
    });
}

#[test]
fn asking_readonly_and_readwrite() {
    check(&[
        ("ASKING", OK),
        ("SET {ask}1 v", OK),
        ("ASKING", OK),
        ("ASKING", OK),
        ("MGET {ask}1 {two}ask", CROSSSLOT),
        ("READONLY", OK),
        ("GET {ask}1", b"$1\r\nv\r\n"),
        ("SET {ask}1 w", OK),
        ("READWRITE", OK),
        ("GET {ask}1", b"$1\r\nw\r\n"),
        ("MULTI", OK),
        ("ASKING", QUEUED),
        ("READONLY", QUEUED),
        ("READWRITE", QUEUED),
        ("EXEC", &[b"*3\r\n", OK, OK, OK].concat()),
    ]);
}
