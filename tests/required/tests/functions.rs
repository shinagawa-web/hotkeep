use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, OK, array, bulk, check, exchange, on_connection, request, run, start_server,
};

const NOT_FOUND: &[u8] = b"-ERR Function not found\r\n";
const NOT_READ_ONLY: &[u8] =
    b"-ERR Can not execute a script with write flag using *_ro command.\r\n";
const BUSY: &[u8] = b"-BUSY Valkey is busy running a script. You can only call FUNCTION KILL or SHUTDOWN NOSAVE.\r\n";

fn library(name: &str, code: &str) -> String {
    format!("#!lua name={name}\n{code}")
}

fn returning(name: &str, value: &str) -> String {
    library(
        name,
        &format!("redis.register_function('{name}', function() return {value} end)"),
    )
}

fn load(connection: &mut Connection, code: &str, reply: &[u8]) {
    let load = request(&[b"FUNCTION", b"LOAD", code.as_bytes()]);
    exchange(connection, &load, reply);
}

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap()
}

fn expect_error(connection: &mut Connection, words: &str) {
    let line = receive_line(connection);
    assert!(
        line.starts_with("-ERR ") && line.contains(words),
        "expected an error with {words:?}, received {line:?}"
    );
}

fn dump(connection: &mut Connection) -> Vec<u8> {
    connection.send(&request(&[b"FUNCTION", b"DUMP"]));
    let length = receive_line(connection)[1..].trim_end().parse().unwrap();
    let bytes = connection.receive_exactly(length);
    connection.expect_reply(b"\r\n");
    bytes
}

fn stats(libraries: usize, functions: usize) -> Vec<u8> {
    format!(
        "*4\r\n$14\r\nrunning_script\r\n$-1\r\n$7\r\nengines\r\n*2\r\n$3\r\nLUA\r\n*4\r\n\
        $15\r\nlibraries_count\r\n:{libraries}\r\n$15\r\nfunctions_count\r\n:{functions}\r\n"
    )
    .into_bytes()
}

fn wait_until_busy(connection: &mut Connection) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        connection.send(&request(&[b"PING"]));
        if receive_line(connection).as_bytes() == BUSY {
            return;
        }
        assert!(Instant::now() < deadline, "the server is not busy");
        sleep(Duration::from_millis(10));
    }
}

#[test]
fn keys_and_values() {
    on_connection(|connection| {
        let code = "redis.register_function('given', function(keys, args) \
            return {keys[1], args[1], #keys, #args} end)";
        load(connection, &library("given", code), b"$5\r\ngiven\r\n");
        run(
            connection,
            "FCALL given 1 a b",
            b"*4\r\n$1\r\na\r\n$1\r\nb\r\n:1\r\n:1\r\n",
        );
        run(connection, "FCALL given 0", b"*0\r\n");
    });
}

#[test]
fn errors_of_calls() {
    check(&[
        ("FCALL unknown 0", NOT_FOUND),
        ("FCALL_RO unknown 0", NOT_FOUND),
    ]);
    on_connection(|connection| {
        load(connection, &returning("calls", "1"), b"$5\r\ncalls\r\n");
        for (line, reply) in [
            (
                "FCALL calls",
                "wrong number of arguments for 'fcall' command",
            ),
            ("FCALL calls x", "Bad number of keys provided"),
            ("FCALL calls -1", "Number of keys can't be negative"),
            (
                "FCALL calls 2 a",
                "Number of keys can't be greater than number of args",
            ),
        ] {
            run(connection, line, format!("-ERR {reply}\r\n").as_bytes());
        }
    });
}

#[test]
fn replaced_library() {
    on_connection(|connection| {
        load(connection, &returning("again", "1"), b"$5\r\nagain\r\n");
        let second = returning("again", "2");
        load(
            connection,
            &second,
            b"-ERR Library 'again' already exists\r\n",
        );
        run(connection, "FCALL again 0", b":1\r\n");
        exchange(
            connection,
            &request(&[b"FUNCTION", b"LOAD", b"REPLACE", second.as_bytes()]),
            b"$5\r\nagain\r\n",
        );
        run(connection, "FCALL again 0", b":2\r\n");
    });
}

#[test]
fn refused_libraries() {
    on_connection(|connection| {
        load(connection, &returning("taken", "1"), b"$5\r\ntaken\r\n");
        let register = "redis.register_function('taken', function() end)";
        for (code, words) in [
            ("return 1".into(), "Missing library metadata"),
            ("#!lua\nreturn 1".into(), "Library name was not given"),
            ("#!nope name=refused\n".into(), "Engine 'nope' not found"),
            (library("bad-name", ""), "Library names can only contain"),
            (library("refused", "return 1"), "No functions registered"),
            (library("refused", "wrong ("), "Error compiling function"),
            (
                library("refused", register),
                "Function taken already exists",
            ),
            (
                library("refused", "redis.call('PING')"),
                "Error registering functions",
            ),
            (library("refused", "x = 1"), "Error registering functions"),
        ] {
            println!("{code}");
            connection.send(&request(&[b"FUNCTION", b"LOAD", code.as_bytes()]));
            expect_error(connection, words);
        }
        run(connection, "FUNCTION LIST LIBRARYNAME refused", b"*0\r\n");
    });
}

#[test]
fn functions_without_writes() {
    on_connection(|connection| {
        let code = "redis.register_function{function_name = 'reads', flags = {'no-writes'}, \
                callback = function(keys) return redis.call('GET', keys[1]) end}
            redis.register_function('writes', function(keys, args) \
                return redis.call('SET', keys[1], args[1]) end)
            redis.register_function{function_name = 'lies', flags = {'no-writes'}, \
                callback = function(keys) return redis.call('DEL', keys[1]) end}";
        load(connection, &library("flags", code), b"$5\r\nflags\r\n");
        run(connection, "FCALL writes 1 flags:a v", OK);
        run(connection, "FCALL_RO writes 1 flags:a x", NOT_READ_ONLY);
        connection.send(&request(&[b"FCALL", b"lies", b"1", b"flags:a"]));
        expect_error(connection, "Write commands are not allowed");
        for command in ["FCALL", "FCALL_RO"] {
            run(
                connection,
                &format!("{command} reads 1 flags:a"),
                b"$1\r\nv\r\n",
            );
        }
    });
}

#[test]
fn listed_library() {
    on_connection(|connection| {
        let code = library(
            "listed",
            "redis.register_function{function_name = 'shown', description = 'text', \
                flags = {'no-writes'}, callback = function() return 1 end}",
        );
        load(connection, &code, b"$6\r\nlisted\r\n");
        let fields = "$12\r\nlibrary_name\r\n$6\r\nlisted\r\n$6\r\nengine\r\n$3\r\nLUA\r\n\
            $9\r\nfunctions\r\n*1\r\n*6\r\n$4\r\nname\r\n$5\r\nshown\r\n\
            $11\r\ndescription\r\n$4\r\ntext\r\n$5\r\nflags\r\n*1\r\n+no-writes\r\n";
        run(
            connection,
            "FUNCTION LIST LIBRARYNAME list*",
            format!("*1\r\n*6\r\n{fields}").as_bytes(),
        );
        let with_code = [
            format!("*1\r\n*8\r\n{fields}").as_bytes(),
            &bulk(b"library_code"),
            &bulk(code.as_bytes()),
        ]
        .concat();
        run(
            connection,
            "FUNCTION LIST WITHCODE LIBRARYNAME listed",
            &with_code,
        );
        run(connection, "FUNCTION LIST LIBRARYNAME other*", b"*0\r\n");
        run(
            connection,
            "FUNCTION LIST NOPE",
            b"-ERR Unknown argument NOPE\r\n",
        );
    });
}

#[test]
fn deleted_and_flushed() {
    let server = start_server();
    let mut connection = server.connect("");
    for name in ["first", "second"] {
        let reply = bulk(name.as_bytes());
        load(&mut connection, &returning(name, "1"), &reply);
    }
    run(&mut connection, "FUNCTION STATS", &stats(2, 2));
    run(&mut connection, "FUNCTION DELETE first", OK);
    run(&mut connection, "FCALL first 0", NOT_FOUND);
    run(&mut connection, "FCALL second 0", b":1\r\n");
    run(
        &mut connection,
        "FUNCTION DELETE first",
        b"-ERR Library not found\r\n",
    );
    run(&mut connection, "FUNCTION FLUSH", OK);
    run(&mut connection, "FCALL second 0", NOT_FOUND);
    run(&mut connection, "FUNCTION LIST", b"*0\r\n");
    run(&mut connection, "FUNCTION STATS", &stats(0, 0));
    run(
        &mut connection,
        "FUNCTION FLUSH NOW",
        b"-ERR FUNCTION FLUSH only supports SYNC|ASYNC option\r\n",
    );
}

#[test]
fn dumped_and_restored() {
    let server = start_server();
    let mut connection = server.connect("");
    load(&mut connection, &returning("old", "1"), b"$3\r\nold\r\n");
    let bytes = dump(&mut connection);
    let restore = request(&[b"FUNCTION", b"RESTORE", &bytes]);
    exchange(
        &mut connection,
        &restore,
        b"-ERR Library old already exists\r\n",
    );
    run(&mut connection, "FUNCTION FLUSH", OK);
    exchange(&mut connection, &restore, OK);
    run(&mut connection, "FCALL old 0", b":1\r\n");
    load(&mut connection, &returning("new", "2"), b"$3\r\nnew\r\n");
    for (policy, reply) in [
        (b"REPLACE".as_slice(), b":2\r\n".as_slice()),
        (b"FLUSH", NOT_FOUND),
    ] {
        let restore = request(&[b"FUNCTION", b"RESTORE", &bytes, policy]);
        exchange(&mut connection, &restore, OK);
        run(&mut connection, "FCALL old 0", b":1\r\n");
        run(&mut connection, "FCALL new 0", reply);
    }
    run(
        &mut connection,
        "FUNCTION RESTORE nonsense",
        b"-ERR DUMP payload version or checksum are wrong\r\n",
    );
}

#[test]
fn stopped_function() {
    let server = start_server();
    let mut runner = server.connect("runner: ");
    let mut other = server.connect("other: ");
    run(&mut other, "CONFIG SET busy-reply-threshold 10", OK);
    run(
        &mut other,
        "FUNCTION KILL",
        b"-NOTBUSY No scripts in execution right now.\r\n",
    );
    let code = "redis.register_function{function_name = 'endless', flags = {'no-writes'}, \
        callback = function() while true do end end}";
    load(&mut other, &library("endless", code), b"$7\r\nendless\r\n");
    runner.send(&request(&[b"FCALL", b"endless", b"0"]));
    wait_until_busy(&mut other);
    run(&mut other, "SCRIPT KILL", BUSY);
    let start = [
        b"*4\r\n$14\r\nrunning_script\r\n*6\r\n$4\r\nname\r\n$7\r\nendless\r\n$7\r\ncommand\r\n",
        array(&["FCALL", "endless", "0"]).as_slice(),
        b"$11\r\nduration_ms\r\n:",
    ]
    .concat();
    run(&mut other, "FUNCTION STATS", &start);
    receive_line(&mut other);
    other.expect_reply(&stats(1, 1)["*4\r\n$14\r\nrunning_script\r\n$-1\r\n".len()..]);
    run(&mut other, "FUNCTION KILL", OK);
    expect_error(&mut runner, "Script killed by user with FUNCTION KILL");
    run(&mut other, "PING", b"+PONG\r\n");
}

#[test]
fn functions_in_transactions_and_scripts() {
    on_connection(|connection| {
        load(connection, &returning("nested", "1"), b"$6\r\nnested\r\n");
        run(connection, "MULTI", OK);
        run(connection, "FCALL nested 0", b"+QUEUED\r\n");
        run(connection, "FCALL unknown 0", b"+QUEUED\r\n");
        let reply = [b"*2\r\n:1\r\n", NOT_FOUND].concat();
        run(connection, "EXEC", &reply);
        let script = b"return redis.call('FCALL', 'nested', 0)";
        connection.send(&request(&[b"EVAL", script, b"0"]));
        expect_error(connection, "command is not allowed from script");
    });
}
