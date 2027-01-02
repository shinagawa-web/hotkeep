use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, OwnServer, expect_seconds_left, request, run, start_server_with};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const MISSING: &[u8] = b"$-1\r\n";
const BAD_WORD: &[u8] =
    b"-ERR DEBUG RELOAD only supports the MERGE, NOFLUSH and NOSAVE options.\r\n";
const NOT_LOADED: &[u8] = b"-ERR Error trying to load the RDB dump, check server logs.\r\n";

fn start() -> (OwnServer, Connection) {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let connection = server.connect("");
    (server, connection)
}

fn fill(connection: &mut Connection, lines: &[&str]) {
    for line in lines {
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        connection.send(&[request(&words), request(&[b"ECHO", b"done"])].concat());
        let mut reply = Vec::new();
        while !reply.ends_with(b"$4\r\ndone\r\n") {
            reply.extend(connection.receive_exactly(1));
        }
        assert!(!reply.starts_with(b"-"), "{line}");
    }
}

fn run_all(connection: &mut Connection, steps: &[(&str, &[u8])]) {
    for (line, reply) in steps {
        println!("{line}");
        run(connection, line, reply);
    }
}

fn digest(connection: &mut Connection) -> Vec<u8> {
    connection.send(&request(&[b"DEBUG", b"DIGEST"]));
    connection.receive_exactly(43)
}

fn load_function(connection: &mut Connection, library: &str, name: &str, result: usize) {
    let code = format!(
        "#!lua name={library}\nredis.register_function('{name}', function() return {result} end)"
    );
    connection.send(&request(&[b"FUNCTION", b"LOAD", code.as_bytes()]));
    let reply = format!("${}\r\n{library}\r\n", library.len());
    connection.expect_reply(reply.as_bytes());
}

#[test]
fn all_kinds_of_values_are_as_before() {
    let (_server, mut connection) = start();
    let members: String = (0..600).map(|number| format!(" {number}")).collect();
    let pairs: String = (0..600).map(|number| format!(" {number} v")).collect();
    fill(
        &mut connection,
        &[
            "SET text value",
            "RPUSH list a b c",
            "SADD set a 1 2",
            &format!("SADD numbers{members}"),
            "HSET hash a 1 b 2",
            &format!("HSET large{pairs}"),
            "HEXPIRE hash 1000 FIELDS 1 a",
            "ZADD sorted 1 a 2.5 b",
            &format!("ZADD scores{members}"),
            "PHSET paths p FIELDS 2 a 1 b 2",
            "XADD stream 1-1 a b",
            "XGROUP CREATE stream group 0",
            "SET timed value EX 1500",
            "SELECT 3",
            "RPUSH other x",
        ],
    );
    let before = digest(&mut connection);
    run(&mut connection, "DEBUG RELOAD", OK);
    assert_eq!(digest(&mut connection), before);
    run_all(
        &mut connection,
        &[
            ("LRANGE other 0 -1", b"*1\r\n$1\r\nx\r\n"),
            ("SELECT 0", OK),
            ("DBSIZE", b":11\r\n"),
            (
                "LRANGE list 0 -1",
                b"*3\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n",
            ),
            ("XGROUP DESTROY stream group", b":1\r\n"),
            ("HPERSIST hash FIELDS 2 a b", b"*2\r\n:1\r\n:-1\r\n"),
        ],
    );
    expect_seconds_left(&mut connection, "timed", 1500);
}

#[test]
fn nosave_goes_back_to_the_file() {
    let (_server, mut connection) = start();
    run_all(
        &mut connection,
        &[
            ("SET a 1", OK),
            ("SAVE", OK),
            ("SET a 2", OK),
            ("SET b 2", OK),
            ("SELECT 3", OK),
            ("SET c 3", OK),
            ("DEBUG RELOAD NOSAVE", OK),
            ("GET c", MISSING),
            ("SELECT 0", OK),
            ("GET a", b"$1\r\n1\r\n"),
            ("GET b", MISSING),
        ],
    );
}

#[test]
fn a_missing_file_leaves_the_data() {
    let (_server, mut connection) = start();
    run_all(
        &mut connection,
        &[
            ("SET a 1", OK),
            ("DEBUG RELOAD NOSAVE", NOT_LOADED),
            ("GET a", b"$1\r\n1\r\n"),
        ],
    );
}

#[test]
fn noflush_keeps_the_other_keys() {
    let (_server, mut connection) = start();
    run_all(
        &mut connection,
        &[
            ("SET a 1", OK),
            ("SAVE", OK),
            ("RENAME a b", OK),
            ("DEBUG RELOAD NOSAVE NOFLUSH", OK),
            ("MGET a b", b"*2\r\n$1\r\n1\r\n$1\r\n1\r\n"),
        ],
    );
}

#[test]
fn merge_replaces_the_keys_of_the_file() {
    let (_server, mut connection) = start();
    run_all(
        &mut connection,
        &[
            ("SET a 1", OK),
            ("SAVE", OK),
            ("SET a 2", OK),
            ("SET b 2", OK),
            ("DEBUG RELOAD nosave noflush merge", OK),
            ("MGET a b", b"*2\r\n$1\r\n1\r\n$1\r\n2\r\n"),
            ("DEBUG RELOAD NOFLUSH MERGE", OK),
            ("MGET a b", b"*2\r\n$1\r\n1\r\n$1\r\n2\r\n"),
            ("SAVE", OK),
            ("SET c 3", OK),
            ("DEBUG RELOAD MERGE NOSAVE", OK),
            ("GET c", MISSING),
        ],
    );
}

#[test]
fn functions_are_loaded_by_the_same_words() {
    let (_server, mut connection) = start();
    load_function(&mut connection, "one", "one", 1);
    run(&mut connection, "DEBUG RELOAD", OK);
    run(&mut connection, "FCALL one 0", b":1\r\n");
    load_function(&mut connection, "two", "two", 2);
    run_all(
        &mut connection,
        &[
            ("DEBUG RELOAD NOSAVE NOFLUSH", NOT_LOADED),
            ("DEBUG RELOAD NOFLUSH", NOT_LOADED),
            ("FUNCTION DELETE two", OK),
            ("SAVE", OK),
            ("FUNCTION DELETE one", OK),
        ],
    );
    load_function(&mut connection, "two", "two", 2);
    run_all(
        &mut connection,
        &[
            ("DEBUG RELOAD NOSAVE NOFLUSH", OK),
            ("DEBUG RELOAD NOSAVE NOFLUSH MERGE", OK),
            ("FCALL one 0", b":1\r\n"),
            ("FCALL two 0", b":2\r\n"),
            ("DEBUG RELOAD NOSAVE", OK),
            ("FCALL one 0", b":1\r\n"),
            ("FCALL two 0", b"-ERR Function not found\r\n"),
        ],
    );
}

#[test]
fn other_words_are_refused() {
    let (_server, mut connection) = start();
    run_all(
        &mut connection,
        &[
            ("DEBUG RELOAD other", BAD_WORD),
            ("DEBUG RELOAD NOSAVE other", BAD_WORD),
            ("DEBUG RELOAD NOSAVE NOSAVE", NOT_LOADED),
        ],
    );
}

#[test]
fn a_transaction_goes_on_after_it() {
    let (_server, mut connection) = start();
    run_all(
        &mut connection,
        &[
            ("SELECT 3", OK),
            ("MULTI", OK),
            ("SET a 1", QUEUED),
            ("DEBUG RELOAD", QUEUED),
            ("INCR a", QUEUED),
            ("EXEC", b"*3\r\n+OK\r\n+OK\r\n:2\r\n"),
            ("DEBUG RELOAD NOSAVE", OK),
            ("GET a", b"$1\r\n1\r\n"),
        ],
    );
}

#[test]
fn an_ended_key_does_not_come_back() {
    let (_server, mut connection) = start();
    run_all(
        &mut connection,
        &[
            ("DEBUG SET-ACTIVE-EXPIRE 0", OK),
            ("SET a 1 PX 20", OK),
            ("SET b 1", OK),
        ],
    );
    sleep(Duration::from_millis(40));
    run_all(
        &mut connection,
        &[("DEBUG RELOAD", OK), ("DBSIZE", b":1\r\n")],
    );
}
