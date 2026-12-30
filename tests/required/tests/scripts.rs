use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, OwnServer, array, bulk, exchange, expect_list, expect_seconds_left,
    get, on_connection, on_connections, request, run, set, start_server,
};

const NULL: &[u8] = b"_\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const NO_SCRIPT: &[u8] = b"-NOSCRIPT No matching script.\r\n";
const UNKNOWN_HASH: &str = "ffffffffffffffffffffffffffffffffffffffff";
const FIRST_KEY: &str = "return KEYS[1]";
const FIRST_KEY_HASH: &str = "4a2267357833227dd98abdedb8cf24b15a986445";
const BUSY: &[u8] =
    b"-BUSY Valkey is busy running a script. You can only call SCRIPT KILL or SHUTDOWN NOSAVE.\r\n";
const WAIT: &str = "local start = os.clock() while os.clock() - start < 0.02 do end ";

const UNLOCK: &str = "
if redis.call('get', KEYS[1]) == ARGV[1] then
    return redis.call('del', KEYS[1])
else
    return 0
end";

const RATE_LIMIT: &str = "
local count = redis.call('INCR', KEYS[1])
if count == 1 then
    redis.call('EXPIRE', KEYS[1], ARGV[2])
end
if count > tonumber(ARGV[1]) then
    return 0
end
return 1";

const MOVE_DUE_JOBS: &str = "
local jobs = redis.call('ZRANGEBYSCORE', KEYS[1], '-inf', ARGV[1], 'LIMIT', 0, ARGV[2])
if #jobs > 0 then
    redis.call('ZREM', KEYS[1], unpack(jobs))
    redis.call('RPUSH', KEYS[2], unpack(jobs))
end
return #jobs";

fn eval_with(command: &str, script: &str, keys: &[&str], values: &[&str]) -> Vec<u8> {
    let count = keys.len().to_string();
    let words = [&[command, script, &count], keys, values].concat();
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    request(&words)
}

fn eval(script: &str, keys: &[&str], values: &[&str]) -> Vec<u8> {
    eval_with("EVAL", script, keys, values)
}

fn check_scripts(cases: &[(&str, &[u8])]) {
    on_connection(|connection| {
        for (script, reply) in cases {
            println!("{script}");
            exchange(connection, &eval(script, &[], &[]), reply);
        }
    });
}

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap()
}

fn expect_error(connection: &mut Connection, code: &str, words: &str) {
    let line = receive_line(connection);
    assert!(
        line.starts_with(&format!("-{code} ")) && line.contains(words),
        "expected the error {code} with {words:?}, received {line:?}"
    );
}

fn check_errors(command: &str, cases: &[(&str, &str, &str)]) {
    on_connection(|connection| {
        for (script, code, words) in cases {
            println!("{script}");
            connection.send(&eval_with(command, script, &[], &[]));
            expect_error(connection, code, words);
        }
    });
}

fn use_resp3(connection: &mut Connection) {
    connection.send(&request(&[b"HELLO", b"3"]));
    connection.send(&request(&[b"PING"]));
    while receive_line(connection) != "+PONG\r\n" {}
}

fn check_both(cases: &[(&str, &[u8], &[u8])]) {
    on_connections(2, |connections| {
        use_resp3(&mut connections[1]);
        for (script, resp2, resp3) in cases {
            println!("{script}");
            exchange(&mut connections[0], &eval(script, &[], &[]), resp2);
            exchange(&mut connections[1], &eval(script, &[], &[]), resp3);
        }
    });
}

fn start_busy_soon() -> OwnServer {
    let server = start_server();
    let mut connection = server.connect("setup: ");
    run(&mut connection, "CONFIG SET busy-reply-threshold 10", OK);
    server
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
        let script = "return {KEYS[1], KEYS[2], ARGV[1], ARGV[2], #KEYS, #ARGV}";
        exchange(
            connection,
            &eval(script, &["a", "b"], &["c", "d"]),
            b"*6\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n$1\r\nd\r\n:2\r\n:2\r\n",
        );
        exchange(
            connection,
            &request(&[
                b"EVAL",
                b"return {KEYS[1], ARGV[1]}",
                b"1",
                b"\0\r\n",
                b"\xff",
            ]),
            b"*2\r\n$3\r\n\0\r\n\r\n$1\r\n\xff\r\n",
        );
        for (line, reply) in [
            ("EVAL 1", "wrong number of arguments for 'eval' command"),
            ("EVAL 1 -1", "Number of keys can't be negative"),
            (
                "EVAL 1 2 a",
                "Number of keys can't be greater than number of args",
            ),
            ("EVAL 1 x", "value is not an integer or out of range"),
        ] {
            run(connection, line, format!("-ERR {reply}\r\n").as_bytes());
        }
    });
}

#[test]
fn simple_values() {
    check_both(&[
        ("return 3.99", b":3\r\n", b":3\r\n"),
        ("return -3.99", b":-3\r\n", b":-3\r\n"),
        (
            "return 2^53",
            b":9007199254740992\r\n",
            b":9007199254740992\r\n",
        ),
        ("return '3.99'", b"$4\r\n3.99\r\n", b"$4\r\n3.99\r\n"),
        ("return true", b":1\r\n", b":1\r\n"),
        ("return false", MISSING, NULL),
        ("return nil", MISSING, NULL),
        ("return", MISSING, NULL),
    ]);
}

#[test]
fn tables() {
    check_both(&[
        ("return {}", b"*0\r\n", b"*0\r\n"),
        ("return {a = 1}", b"*0\r\n", b"*0\r\n"),
        (
            "return {1, 2, nil, 4}",
            b"*2\r\n:1\r\n:2\r\n",
            b"*2\r\n:1\r\n:2\r\n",
        ),
        (
            "return {1.9, false, {'x'}}",
            b"*3\r\n:1\r\n$-1\r\n*1\r\n$1\r\nx\r\n",
            b"*3\r\n:1\r\n_\r\n*1\r\n$1\r\nx\r\n",
        ),
        (
            "return {'a', {ok = 'x'}, {err = 'E y'}}",
            b"*3\r\n$1\r\na\r\n+x\r\n-E y\r\n",
            b"*3\r\n$1\r\na\r\n+x\r\n-E y\r\n",
        ),
    ]);
}

#[test]
fn status_and_error_replies() {
    check_scripts(&[
        ("return {ok = 'fine'}", b"+fine\r\n"),
        ("return {err = 'BAD thing'}", b"-BAD thing\r\n"),
        ("return {ok = 'a\\nb'}", b"+a b\r\n"),
        ("return redis.status_reply('FINE')", b"+FINE\r\n"),
        ("return redis.error_reply('BAD thing')", b"-BAD thing\r\n"),
        ("return redis.error_reply('thing')", b"-ERR thing\r\n"),
        ("return redis.status_reply('FINE').ok", b"$4\r\nFINE\r\n"),
    ]);
}

#[test]
fn typed_tables() {
    check_both(&[
        ("return {double = 1.5}", b"$3\r\n1.5\r\n", b",1.5\r\n"),
        (
            "return {map = {a = 1}}",
            b"*2\r\n$1\r\na\r\n:1\r\n",
            b"%1\r\n$1\r\na\r\n:1\r\n",
        ),
        (
            "return {set = {a = true}}",
            b"*1\r\n$1\r\na\r\n",
            b"~1\r\n$1\r\na\r\n",
        ),
        (
            "return {big_number = '123456789012345678901'}",
            b"$21\r\n123456789012345678901\r\n",
            b"(123456789012345678901\r\n",
        ),
        (
            "return {verbatim_string = {format = 'txt', string = 'hi'}}",
            b"$2\r\nhi\r\n",
            b"=6\r\ntxt:hi\r\n",
        ),
    ]);
}

#[test]
fn replies_inside_a_script() {
    check_scripts(&[
        (
            "return type(redis.call('GET', 'inside:none'))",
            b"$7\r\nboolean\r\n",
        ),
        (
            "return redis.call('SET', 'inside:a', 5).ok",
            b"$2\r\nOK\r\n",
        ),
        ("return redis.call('SET', 'inside:a', 6)", OK),
        ("return redis.call('GET', 'inside:a') + 1", b":7\r\n"),
        (
            "return type(redis.call('INCR', 'inside:n'))",
            b"$6\r\nnumber\r\n",
        ),
        (
            "return #redis.call('MGET', 'inside:a', 'inside:none')",
            b":2\r\n",
        ),
    ]);
}

#[test]
fn resp3_inside_a_script() {
    let missing = "redis.setresp(3) return type(redis.call('GET', 'resp3:none'))";
    let score = "redis.call('ZADD', 'resp3:z', 1.5, 'm') redis.setresp(3) \
        return redis.call('ZSCORE', 'resp3:z', 'm')";
    let double = "redis.setresp(3) return redis.call('ZSCORE', 'resp3:z', 'm').double * 2";
    let fields = "redis.call('HSET', 'resp3:h', 'f', 'v') redis.setresp(3) \
        return redis.call('HGETALL', 'resp3:h')";
    let without = "return redis.call('HGETALL', 'resp3:h')";
    let array: &[u8] = b"*2\r\n$1\r\nf\r\n$1\r\nv\r\n";
    check_both(&[
        (missing, b"$3\r\nnil\r\n", b"$3\r\nnil\r\n"),
        (score, b"$3\r\n1.5\r\n", b",1.5\r\n"),
        (double, b":3\r\n", b":3\r\n"),
        (fields, array, b"%1\r\n$1\r\nf\r\n$1\r\nv\r\n"),
        (without, array, array),
    ]);
    check_errors(
        "EVAL",
        &[("redis.setresp(4)", "ERR", "RESP version must be 2 or 3.")],
    );
}

#[test]
fn failing_scripts() {
    on_connection(|connection| set(connection, b"call:text", b"v"));
    check_errors(
        "EVAL",
        &[
            (
                "redis.call('NOPE')",
                "ERR",
                "Unknown command called from script",
            ),
            (
                "redis.call('SET', 'call:a')",
                "ERR",
                "Wrong number of args calling command from script",
            ),
            (
                "redis.call()",
                "ERR",
                "Please specify at least one argument for this call",
            ),
            (
                "redis.call('GET', {})",
                "ERR",
                "Command arguments must be strings or integers",
            ),
            (
                "redis.call('LPUSH', 'call:text', 'v')",
                "WRONGTYPE",
                "Operation against a key holding the wrong kind of value",
            ),
            ("retur 1", "ERR", "Error compiling script"),
            ("error('oops')", "ERR", "oops"),
            ("error({err = 'MY problem'})", "MY", "problem"),
            (
                "redis.call('SET', 'call:kept', 1) error('late')",
                "ERR",
                "late",
            ),
        ],
    );
    on_connection(|connection| get(connection, b"call:kept", b"$1\r\n1\r\n"));
}

#[test]
fn errors_of_pcall() {
    let wrong_type = "WRONGTYPE Operation against a key holding the wrong kind of value";
    check_scripts(&[
        ("return redis.call('SET', 'pcall:text', 'v')", OK),
        (
            "return redis.pcall('LPUSH', 'pcall:text', 'v')",
            format!("-{wrong_type}\r\n").as_bytes(),
        ),
        (
            "return redis.pcall('LPUSH', 'pcall:text', 'v').err",
            &bulk(wrong_type.as_bytes()),
        ),
        (
            "redis.pcall('NOPE') return redis.call('GET', 'pcall:text')",
            b"$1\r\nv\r\n",
        ),
        (
            "return pcall(redis.call, 'NOPE') and 'fine' or 'failed'",
            b"$6\r\nfailed\r\n",
        ),
    ]);
}

#[test]
fn functions_of_the_server() {
    check_scripts(&[
        ("return server.call('PING')", b"+PONG\r\n"),
        ("return server == redis and 1 or 0", b":1\r\n"),
        (
            "return redis.sha1hex('')",
            &bulk(b"da39a3ee5e6b4b0d3255bfef95601890afd80709"),
        ),
        ("return redis.replicate_commands()", b":1\r\n"),
        ("return redis.log(redis.LOG_WARNING, 'text')", MISSING),
        (
            "return {redis.LOG_DEBUG, redis.LOG_VERBOSE, redis.LOG_NOTICE, redis.LOG_WARNING}",
            b"*4\r\n:0\r\n:1\r\n:2\r\n:3\r\n",
        ),
    ]);
}

#[test]
fn json() {
    check_scripts(&[
        (
            "return cjson.encode({1, 2.5, 'x', true, cjson.null})",
            &bulk(b"[1,2.5,\"x\",true,null]"),
        ),
        (
            "return cjson.encode({a = {b = 'c/d'}})",
            &bulk(br#"{"a":{"b":"c\/d"}}"#),
        ),
        ("return cjson.encode({})", b"$2\r\n{}\r\n"),
        (
            r#"local t = cjson.decode('{"a":"x","b":[1,2],"c":null}')
            return {t.a, t.b[2], t.c == cjson.null}"#,
            b"*3\r\n$1\r\nx\r\n:2\r\n:1\r\n",
        ),
    ]);
    check_errors(
        "EVAL",
        &[("return cjson.decode('{')", "ERR", "Expected object key")],
    );
}

#[test]
fn packed_values() {
    check_scripts(&[
        (
            "return cmsgpack.pack({1, 'a', true})",
            b"$5\r\n\x93\x01\xa1a\xc3\r\n",
        ),
        (
            "return cmsgpack.unpack(cmsgpack.pack({1, 'a', {2}}))",
            b"*3\r\n:1\r\n$1\r\na\r\n*1\r\n:2\r\n",
        ),
        (
            "return struct.pack('>I2HB', 1, 2, 3)",
            b"$5\r\n\0\x01\0\x02\x03\r\n",
        ),
        (
            "return {struct.unpack('>I2', '\\1\\2')}",
            b"*2\r\n:258\r\n:3\r\n",
        ),
        (
            "return {bit.band(12, 10), bit.bor(12, 10), bit.bxor(12, 10), bit.lshift(1, 4)}",
            b"*4\r\n:8\r\n:14\r\n:6\r\n:16\r\n",
        ),
        ("return bit.tohex(255)", b"$8\r\n000000ff\r\n"),
    ]);
}

#[test]
fn refused_globals() {
    let missing = "Script attempted to access nonexistent global variable";
    let readonly = "Attempt to modify a readonly table";
    check_errors(
        "EVAL",
        &[
            ("return unknown", "ERR", missing),
            ("return io.open('/etc/passwd')", "ERR", missing),
            ("return require('os')", "ERR", missing),
            ("return dofile('/etc/passwd')", "ERR", missing),
            ("return loadfile('/etc/passwd')", "ERR", missing),
            ("return package.path", "ERR", missing),
            ("return debug.getinfo(1)", "ERR", missing),
            ("print('text')", "ERR", missing),
            ("return os.execute('true')", "ERR", ""),
            ("return os.getenv('PATH')", "ERR", ""),
            ("unknown = 1", "ERR", readonly),
            ("redis.call = nil", "ERR", readonly),
            ("string.new = 1", "ERR", readonly),
        ],
    );
}

#[test]
fn scripts_by_hash() {
    on_connection(|connection| {
        let load = request(&[b"SCRIPT", b"LOAD", FIRST_KEY.as_bytes()]);
        exchange(connection, &load, &bulk(FIRST_KEY_HASH.as_bytes()));
        for hash in [FIRST_KEY_HASH, &FIRST_KEY_HASH.to_uppercase()] {
            run(connection, &format!("EVALSHA {hash} 1 k"), b"$1\r\nk\r\n");
        }
        run(
            connection,
            &format!("EVALSHA_RO {FIRST_KEY_HASH} 1 k"),
            b"$1\r\nk\r\n",
        );
        for command in ["EVALSHA", "EVALSHA_RO"] {
            run(
                connection,
                &format!("{command} {UNKNOWN_HASH} 0"),
                NO_SCRIPT,
            );
        }
        run(connection, "EVALSHA short 0", NO_SCRIPT);
    });
}

#[test]
fn known_scripts() {
    on_connection(|connection| {
        exchange(
            connection,
            &eval("return 'known'", &[], &[]),
            &bulk(b"known"),
        );
        connection.send(&eval("return redis.sha1hex(\"return 'known'\")", &[], &[]));
        assert_eq!(receive_line(connection), "$40\r\n");
        let hash = receive_line(connection).trim_end().to_string();
        run(
            connection,
            &format!("SCRIPT EXISTS {hash} {UNKNOWN_HASH}"),
            b"*2\r\n:1\r\n:0\r\n",
        );
        run(
            connection,
            &format!("SCRIPT SHOW {hash}"),
            &bulk(b"return 'known'"),
        );
        run(
            connection,
            &format!("SCRIPT SHOW {UNKNOWN_HASH}"),
            NO_SCRIPT,
        );
        connection.send(&request(&[b"SCRIPT", b"LOAD", b"wrong ("]));
        expect_error(connection, "ERR", "Error compiling script");
        run(
            connection,
            "SCRIPT EXISTS",
            b"-ERR wrong number of arguments for 'script|exists' command\r\n",
        );
        run(
            connection,
            "SCRIPT NOPE",
            b"-ERR unknown subcommand 'NOPE'. Try SCRIPT HELP.\r\n",
        );
    });
}

#[test]
fn flushed_scripts() {
    let server = start_server();
    let mut connection = server.connect("");
    for flush in ["SCRIPT FLUSH", "SCRIPT FLUSH SYNC", "SCRIPT FLUSH ASYNC"] {
        exchange(
            &mut connection,
            &eval(FIRST_KEY, &["k"], &[]),
            b"$1\r\nk\r\n",
        );
        let evalsha = format!("EVALSHA {FIRST_KEY_HASH} 1 k");
        run(&mut connection, &evalsha, b"$1\r\nk\r\n");
        run(&mut connection, flush, OK);
        run(&mut connection, &evalsha, NO_SCRIPT);
    }
    run(
        &mut connection,
        "SCRIPT FLUSH NOW",
        b"-ERR SCRIPT FLUSH only support SYNC|ASYNC option\r\n",
    );
}

#[test]
fn one_step_for_other_clients() {
    let script = "local n = tonumber(redis.call('GET', KEYS[1]) or 0) \
        redis.call('SET', KEYS[1], n + 1) return 1";
    let requests = eval(script, &["step:n"], &[]).repeat(200);
    on_connections(4, |connections| {
        for connection in &mut *connections {
            connection.send(&requests);
        }
        for connection in &mut *connections {
            connection.expect_reply(&b":1\r\n".repeat(200));
        }
        get(&mut connections[0], b"step:n", b"$3\r\n800\r\n");
    });
}

#[test]
fn read_only_scripts() {
    on_connection(|connection| set(connection, b"read:a", b"v"));
    let refused = "Write commands are not allowed from read-only scripts.";
    let write = "return redis.call('SET', 'read:a', 'x')";
    check_errors("EVAL_RO", &[(write, "ERR", refused)]);
    let flagged = format!("#!lua flags=no-writes\n{write}");
    check_errors("EVAL", &[(&flagged, "ERR", refused)]);
    on_connection(|connection| {
        let read = "return redis.call('GET', KEYS[1])";
        exchange(
            connection,
            &eval_with("EVAL_RO", read, &["read:a"], &[]),
            b"$1\r\nv\r\n",
        );
    });
}

#[test]
fn stopped_script() {
    let server = start_busy_soon();
    let mut runner = server.connect("runner: ");
    let mut other = server.connect("other: ");
    run(
        &mut other,
        "SCRIPT KILL",
        b"-NOTBUSY No scripts in execution right now.\r\n",
    );
    runner.send(&eval("while true do end", &[], &[]));
    wait_until_busy(&mut other);
    run(&mut other, "GET a", BUSY);
    run(&mut other, "SCRIPT EXISTS a", BUSY);
    run(&mut other, "SCRIPT KILL", OK);
    expect_error(&mut runner, "ERR", "Script killed by user with SCRIPT KILL");
    run(&mut other, "PING", b"+PONG\r\n");
    run(&mut runner, "PING", b"+PONG\r\n");
}

#[test]
fn script_that_wrote_is_not_stopped() {
    let server = start_busy_soon();
    let mut runner = server.connect("runner: ");
    let mut other = server.connect("other: ");
    let script = "redis.call('SET', 'a', 1) local start = os.clock() \
        while os.clock() - start < 0.4 do end return redis.call('INCR', 'a')";
    runner.send(&eval(script, &[], &[]));
    wait_until_busy(&mut other);
    run(&mut other, "GET a", BUSY);
    run(&mut other, "SCRIPT KILL", b"-UNKILLABLE Sorry the script already executed write commands against the dataset. You can either wait the script termination or kill the server in a hard way using the SHUTDOWN NOSAVE command.\r\n");
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut reply = Vec::new();
    while reply.is_empty() && Instant::now() < deadline {
        reply = runner.receive_for(Duration::from_millis(20)).0;
    }
    assert_eq!(reply.escape_ascii().to_string(), r":2\r\n");
    run(&mut other, "GET a", b"$1\r\n2\r\n");
}

#[test]
fn scripts_in_transactions() {
    on_connections(2, |connections| {
        let [connection, other] = connections else {
            unreachable!()
        };
        let increment = eval("return redis.call('INCR', KEYS[1])", &["multi:n"], &[]);
        run(connection, "WATCH multi:n", OK);
        run(connection, "MULTI", OK);
        exchange(connection, &increment, QUEUED);
        run(connection, &format!("EVALSHA {UNKNOWN_HASH} 0"), QUEUED);
        run(connection, "GET multi:n", QUEUED);
        run(
            connection,
            "EXEC",
            &[b"*3\r\n:1\r\n", NO_SCRIPT, b"$1\r\n1\r\n"].concat(),
        );
        run(connection, "WATCH multi:n", OK);
        exchange(other, &increment, b":2\r\n");
        run(connection, "MULTI", OK);
        exchange(connection, &increment, QUEUED);
        run(connection, "EXEC", b"*-1\r\n");
        get(connection, b"multi:n", b"$1\r\n2\r\n");
    });
}

#[test]
fn blocking_commands_do_not_wait() {
    check_scripts(&[
        ("return redis.call('BLPOP', 'block:none', 0)", MISSING),
        (
            "return redis.call('BLMOVE', 'block:none', 'block:b', 'LEFT', 'LEFT', 0)",
            MISSING,
        ),
        ("return redis.call('BZPOPMIN', 'block:none', 0)", MISSING),
        (
            "return redis.call('XREAD', 'BLOCK', 0, 'STREAMS', 'block:none', '$')",
            MISSING,
        ),
        (
            "redis.call('RPUSH', 'block:a', 'v') return redis.call('BLPOP', 'block:a', 0)",
            &array(&["block:a", "v"]),
        ),
    ]);
}

#[test]
fn commands_not_allowed() {
    let commands = [
        "'MULTI'",
        "'EXEC'",
        "'WATCH', 'a'",
        "'SUBSCRIBE', 'a'",
        "'EVAL', 'return 1', 0",
        "'SCRIPT', 'FLUSH'",
        "'FCALL', 'f', 0",
        "'AUTH', 'x'",
        "'HELLO', 3",
        "'CLIENT', 'ID'",
        "'CONFIG', 'GET', 'x'",
        "'MONITOR'",
        "'SHUTDOWN'",
        "'RESET'",
        "'QUIT'",
    ];
    on_connection(|connection| {
        for command in commands {
            println!("{command}");
            connection.send(&eval(&format!("redis.call({command})"), &[], &[]));
            expect_error(connection, "ERR", "command is not allowed from script");
        }
    });
}

#[test]
fn database_of_a_script() {
    on_connection(|connection| {
        let script = "redis.call('SELECT', 5) redis.call('SET', KEYS[1], 'v') \
            return redis.call('GET', KEYS[1])";
        exchange(
            connection,
            &eval(script, &["database:a"], &[]),
            b"$1\r\nv\r\n",
        );
        get(connection, b"database:a", MISSING);
        run(connection, "SELECT 5", OK);
        get(connection, b"database:a", b"$1\r\nv\r\n");
    });
}

#[test]
fn time_stands_still() {
    on_connection(|connection| {
        let expiry = format!(
            "redis.call('SET', KEYS[1], 'v', 'PX', 1) {WAIT}\
            return {{redis.call('GET', KEYS[1]), redis.call('PTTL', KEYS[1])}}"
        );
        exchange(
            connection,
            &eval(&expiry, &["still:a"], &[]),
            b"*2\r\n$1\r\nv\r\n:1\r\n",
        );
        get(connection, b"still:a", MISSING);
        let time = format!(
            "local a = redis.call('TIME') {WAIT} local b = redis.call('TIME') \
            return a[1] == b[1] and a[2] == b[2]"
        );
        exchange(connection, &eval(&time, &[], &[]), b":1\r\n");
    });
}

#[test]
fn lock_released_by_its_owner() {
    on_connection(|connection| {
        run(connection, "SET lock:a owner NX PX 30000", OK);
        exchange(
            connection,
            &eval(UNLOCK, &["lock:a"], &["other"]),
            b":0\r\n",
        );
        get(connection, b"lock:a", b"$5\r\nowner\r\n");
        exchange(
            connection,
            &eval(UNLOCK, &["lock:a"], &["owner"]),
            b":1\r\n",
        );
        get(connection, b"lock:a", MISSING);
        exchange(
            connection,
            &eval(UNLOCK, &["lock:a"], &["owner"]),
            b":0\r\n",
        );
    });
}

#[test]
fn rate_limit_and_due_jobs() {
    on_connection(|connection| {
        let hit = eval(RATE_LIMIT, &["limit:a"], &["2", "1000"]);
        for reply in [b":1\r\n", b":1\r\n", b":0\r\n"] {
            exchange(connection, &hit, reply);
        }
        expect_seconds_left(connection, "limit:a", 1000);
        run(connection, "ZADD jobs:later 1 a 2 b 3 c 9 d", b":4\r\n");
        let due = eval(MOVE_DUE_JOBS, &["jobs:later", "jobs:ready"], &["5", "2"]);
        for reply in [b":2\r\n", b":1\r\n", b":0\r\n"] {
            exchange(connection, &due, reply);
        }
        expect_list(connection, b"jobs:ready", &["a", "b", "c"]);
        run(connection, "ZCARD jobs:later", b":1\r\n");
    });
}

#[test]
fn memory_limit() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "CONFIG SET maxmemory 1", OK);
    connection.send(&eval("redis.call('SET', 'a', 'v')", &[], &[]));
    expect_error(&mut connection, "OOM", "command not allowed");
    exchange(&mut connection, &eval("return 1", &[], &[]), b":1\r\n");
    run(&mut connection, "EXISTS a", b":0\r\n");
}
