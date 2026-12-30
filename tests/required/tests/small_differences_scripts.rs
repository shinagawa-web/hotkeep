use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, array, bulk, exchange, on_connection, request, run, set};

const PUBLISH: &str = "return redis.call('publish', 'channel', 'x')";
const SPUBLISH: &str = "return redis.call('spublish', 'channel', 'x')";
const LONGEST_WAIT: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(20);
const INVALID_METADATA: &[u8] = b"-ERR Invalid library metadata\r\n";

fn check_words(words: &[&str], reply: &[u8]) {
    println!("{words:?}");
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    on_connection(|connection| exchange(connection, &request(&words), reply));
}

fn check_eval(script: &str, reply: &[u8]) {
    check_words(&["EVAL", script, "0"], reply);
}

fn write_refused(place: &str) -> Vec<u8> {
    format!("-ERR Write commands are not allowed from read-only scripts. script: on @{place}.\r\n")
        .into_bytes()
}

fn check_load(first_line: &str, reply: &[u8]) {
    let name = first_line.replace(|letter: char| !letter.is_ascii_alphanumeric(), "_");
    let code = format!("{first_line}\nredis.register_function('{name}', function() end)");
    check_words(&["FUNCTION", "LOAD", "REPLACE", &code], reply);
}

fn check_missing_while_loading(lines: &[(&str, &str)]) {
    for (line, name) in lines {
        let code = format!(
            "#!lua name=missing\n{line}\nredis.register_function('missing', function() end)"
        );
        let reply = format!(
            "-ERR Error registering functions: ERR user_function:2: \
             Script attempted to access nonexistent global variable '{name}'\r\n"
        );
        check_words(&["FUNCTION", "LOAD", "REPLACE", &code], reply.as_bytes());
    }
}

fn check_caught(calls: &[(&str, &str)]) {
    for (call, text) in calls {
        let script = format!("local ok, e = pcall({call}) return {{type(e), tostring(e)}}");
        check_eval(&script, &array(&["string", text]));
    }
}

fn check_unpack(count: usize, call: &str, reply: &[u8]) {
    println!("{count} values, {call}");
    let script = format!("local t = {{}} for i = 1, {count} do t[i] = i end return {call}");
    let key = format!("unpacked {count} {call}");
    let eval = request(&[b"EVAL", script.as_bytes(), b"1", key.as_bytes()]);
    on_connection(|connection| {
        connection.send(&request(&[b"DEL", key.as_bytes()]));
        connection.receive_exactly(4);
        exchange(connection, &eval, reply);
    });
}

fn use_resp3(connection: &mut Connection) {
    connection.send(&[request(&[b"HELLO", b"3"]), request(&[b"PING"])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(b"+PONG\r\n") {
        reply.extend(connection.receive_exactly(1));
    }
}

fn idle_time(connection: &mut Connection, key: &str) -> String {
    connection.send(&request(&[b"OBJECT", b"IDLETIME", key.as_bytes()]));
    String::from_utf8(connection.receive_exactly(4)).unwrap()
}

fn wait_until_idle(connection: &mut Connection, key: &str) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while [":0\r\n", ":1\r\n"].contains(&idle_time(connection, key).as_str()) {
        assert!(Instant::now() < deadline, "{key} does not become idle");
        sleep(PAUSE);
    }
}

fn check_touch(key: &str, touch: &[&str]) {
    on_connection(|connection| {
        set(connection, key.as_bytes(), b"v");
        run(connection, "CLIENT NO-TOUCH ON", OK);
        wait_until_idle(connection, key);
        let words: Vec<_> = touch.iter().map(|word| word.as_bytes()).collect();
        exchange(connection, &request(&words), b":1\r\n");
        let idle = idle_time(connection, key);
        assert!([":0\r\n", ":1\r\n"].contains(&idle.as_str()), "{idle:?}");
        run(connection, "CLIENT NO-TOUCH OFF", OK);
    });
}

#[test]
fn eval_ro_refuses_publish() {
    check_words(&["EVAL_RO", PUBLISH, "0"], &write_refused("user_script:1"));
}

#[test]
fn eval_ro_refuses_spublish() {
    check_words(&["EVAL_RO", SPUBLISH, "0"], &write_refused("user_script:1"));
}

#[test]
fn eval_ro_refuses_publish_in_pcall() {
    let script = "return redis.pcall('publish', 'channel', 'x').err";
    let text = b"ERR Write commands are not allowed from read-only scripts.";
    check_words(&["EVAL_RO", script, "0"], &bulk(text));
}

#[test]
fn evalsha_ro_refuses_publish() {
    on_connection(|connection| {
        connection.send(&request(&[b"SCRIPT", b"LOAD", PUBLISH.as_bytes()]));
        let hash = connection.receive_exactly(47)[5..45].to_vec();
        let call = request(&[b"EVALSHA_RO", &hash, b"0"]);
        exchange(connection, &call, &write_refused("user_script:1"));
    });
}

#[test]
fn scripts_with_no_writes_refuse_publish_and_spublish() {
    for call in [PUBLISH, SPUBLISH] {
        let script = format!("#!lua flags=no-writes\n{call}");
        check_eval(&script, &write_refused("user_script:2"));
    }
}

#[test]
fn functions_with_no_writes_refuse_publish() {
    let code = format!(
        "#!lua name=publishing\nredis.register_function{{function_name = 'publishing', \
         flags = {{'no-writes'}}, callback = function() {PUBLISH} end}}"
    );
    on_connection(|connection| {
        let load = request(&[b"FUNCTION", b"LOAD", b"REPLACE", code.as_bytes()]);
        exchange(connection, &load, &bulk(b"publishing"));
        for line in ["FCALL_RO publishing 0", "FCALL publishing 0"] {
            run(connection, line, &write_refused("user_function:2"));
        }
    });
}

#[test]
fn scripts_refuse_save_bgsave_and_latency_reset() {
    for call in ["'save'", "'bgsave'", "'latency', 'reset'"] {
        for eval in ["EVAL", "EVAL_RO"] {
            check_words(
                &[eval, &format!("return redis.call({call})"), "0"],
                b"-ERR This Valkey command is not allowed from script script: on @user_script:1.\r\n",
            );
        }
    }
}

#[test]
fn big_number_with_a_line_break() {
    check_eval(r"return {big_number = '1\r\n2'}", b"$4\r\n1  2\r\n");
    check_eval(r"return {big_number = '\r\n'}", b"$2\r\n  \r\n");
}

#[test]
fn big_number_with_only_a_carriage_return() {
    check_eval(r"return {big_number = '1\r2'}", b"$3\r\n1 2\r\n");
    check_eval(r"return {big_number = '\r'}", b"$1\r\n \r\n");
}

#[test]
fn big_number_with_only_a_line_feed() {
    check_eval(r"return {big_number = '1\n2'}", b"$3\r\n1 2\r\n");
    check_eval(r"return {big_number = '12\n'}", b"$3\r\n12 \r\n");
}

#[test]
fn big_number_with_a_line_break_in_an_array() {
    check_eval(
        r"return {{big_number = '1\r\n2'}, 3}",
        b"*2\r\n$4\r\n1  2\r\n:3\r\n",
    );
}

#[test]
fn line_breaks_at_the_end_of_an_error() {
    check_eval(r"return {err = '12\n'}", b"-12\r\n");
    check_eval(r"return {err = '\r\n'}", b"-\r\n");
    check_eval(r"return redis.error_reply('12\n\n')", b"-ERR 12\r\n");
}

#[test]
fn format_of_a_verbatim_string_has_three_letters() {
    on_connection(|connection| {
        use_resp3(connection);
        for (format, reply) in [("abcd", b"=5\r\nabc:x\r\n"), ("a", b"=5\r\na  :x\r\n")] {
            let script =
                format!("return {{verbatim_string = {{format = '{format}', string = 'x'}}}}");
            let eval = request(&[b"EVAL", script.as_bytes(), b"0"]);
            exchange(connection, &eval, reply);
        }
    });
}

#[test]
fn unpack_of_7990_to_7999_values_into_call() {
    for count in [7990, 7997, 7998, 7999] {
        let reply = format!(":{count}\r\n");
        for call in ["call", "pcall"] {
            let call = format!("redis.{call}('rpush', KEYS[1], unpack(t))");
            check_unpack(count, &call, reply.as_bytes());
        }
    }
}

#[test]
fn unpack_with_first_into_call() {
    for count in [7990, 7998] {
        let reply = format!(":{count}\r\n");
        check_unpack(
            count,
            "redis.call('rpush', KEYS[1], unpack(t, 1))",
            reply.as_bytes(),
        );
    }
}

#[test]
fn unpack_with_first_and_last_into_call() {
    for (first, last) in [(1, 7990), (1, 7997), (101, 8097)] {
        let call = format!("redis.call('rpush', KEYS[1], unpack(t, {first}, {last}))");
        let reply = format!(":{}\r\n", last - first + 1);
        check_unpack(last, &call, reply.as_bytes());
    }
}

#[test]
fn unpack_of_7998_and_7999_values() {
    for count in [7998, 7999] {
        let reply = format!(":{count}\r\n");
        check_unpack(count, "select('#', unpack(t))", reply.as_bytes());
        check_unpack(count, "#{unpack(t)}", reply.as_bytes());
    }
}

#[test]
fn unpack_without_a_table() {
    check_eval(
        "return unpack()",
        b"-ERR user_script:1: bad argument #1 to 'unpack' (table expected, got no value) script: on @user_script:1.\r\n",
    );
}

#[test]
fn caught_errors_of_log_are_strings() {
    let number = "ERR First argument must be a number (log level).";
    check_caught(&[
        (
            "redis.log",
            "ERR server.log() requires two arguments or more.",
        ),
        (
            "redis.log, 1",
            "ERR server.log() requires two arguments or more.",
        ),
        ("redis.log, 'a', 'b'", number),
        ("redis.log, 9, 'x'", "ERR Invalid log level."),
        ("server.log, -1, 'x'", "ERR Invalid log level."),
    ]);
}

#[test]
fn caught_errors_of_set_repl_are_strings() {
    let one = "ERR server.set_repl() requires one argument.";
    let flags = "ERR Invalid replication flags. \
                 Use REPL_AOF, REPL_REPLICA, REPL_ALL or REPL_NONE.";
    check_caught(&[
        ("redis.set_repl", one),
        ("redis.set_repl, 1, 2", one),
        ("redis.set_repl, 99", flags),
    ]);
}

#[test]
fn caught_errors_of_setresp_are_strings() {
    let one = "ERR server.setresp() requires one argument.";
    let version = "ERR RESP version must be 2 or 3.";
    check_caught(&[
        ("redis.setresp", one),
        ("redis.setresp, 2, 3", one),
        ("redis.setresp, 5", version),
        ("redis.setresp, 'x'", version),
    ]);
}

#[test]
fn caught_errors_of_sha1hex_are_strings() {
    let text = "ERR wrong number of arguments";
    check_caught(&[("redis.sha1hex", text), ("redis.sha1hex, 1, 2", text)]);
}

#[test]
fn caught_errors_of_call_are_strings() {
    let count = "ERR Wrong number of args calling command from script";
    check_caught(&[
        (
            "redis.call",
            "ERR Please specify at least one argument for this call",
        ),
        (
            "redis.call, 'nope'",
            "ERR Unknown command called from script",
        ),
        ("redis.call, 'get'", count),
        (
            "redis.call, {}",
            "ERR Command arguments must be strings or integers",
        ),
    ]);
}

#[test]
fn caught_errors_of_commands_are_strings() {
    on_connection(|connection| {
        set(connection, b"text", b"x");
        let script = "local ok, e = pcall(redis.call, 'incr', KEYS[1]) return type(e)";
        let eval = request(&[b"EVAL", script.as_bytes(), b"1", b"text"]);
        exchange(connection, &eval, &bulk(b"string"));
    });
}

#[test]
fn caught_errors_of_acl_check_cmd_are_strings() {
    check_caught(&[
        (
            "redis.acl_check_cmd",
            "ERR Please specify at least one argument for this call",
        ),
        (
            "redis.acl_check_cmd, 'nope'",
            "ERR Invalid command passed to server.acl_check_cmd()",
        ),
        (
            "redis.acl_check_cmd, {}",
            "ERR Command arguments must be strings or integers",
        ),
    ]);
}

#[test]
fn caught_error_raised_again() {
    check_eval(
        "local ok, e = pcall(redis.log) error(e)",
        b"-ERR user_script:1: ERR server.log() requires two arguments or more. script: on @user_script:1.\r\n",
    );
}

#[test]
fn metatable_of_the_global_table() {
    check_eval("return type(getmetatable(_G))", &bulk(b"table"));
    check_eval(
        "local names = {} for name, value in pairs(getmetatable(_G)) do \
         names[#names + 1] = name .. ' ' .. type(value) end return names",
        &array(&["__index function"]),
    );
}

#[test]
fn metatable_of_the_global_table_is_readonly() {
    let reply =
        b"-ERR user_script:1: Attempt to modify a readonly table script: on @user_script:1.\r\n";
    check_eval("getmetatable(_G).__index = nil", reply);
    check_eval("getmetatable(_G).x = 1", reply);
}

#[test]
fn metatable_of_a_string() {
    check_eval("return type(getmetatable('').__index)", &bulk(b"table"));
}

#[test]
fn metatables_of_libraries_are_missing() {
    for name in ["redis", "math", "string", "cjson"] {
        let script = format!("return type(getmetatable({name}))");
        check_eval(&script, &bulk(b"nil"));
    }
}

#[test]
fn function_load_with_a_quoted_name() {
    check_load("#!lua name=\"quoted_twice\"", &bulk(b"quoted_twice"));
    check_load("#!lua name='quoted_once'", &bulk(b"quoted_once"));
}

#[test]
fn function_load_with_quotes_at_other_places() {
    check_load("#!lua \"name=whole\"", &bulk(b"whole"));
    check_load("#!lua 'name=whole_once'", &bulk(b"whole_once"));
    check_load("#!lua name=pa\"rt\"", &bulk(b"part"));
    check_load("#!\"lua\" name=engine", &bulk(b"engine"));
    check_load("#!lua name=\"\\x68ex\"", &bulk(b"hex"));
}

#[test]
fn function_load_with_a_space_between_quotes() {
    check_load(
        "#!lua name=\"a b\"",
        b"-ERR Library names can only contain letters, numbers, or underscores(_) and must be at least one character long\r\n",
    );
}

#[test]
fn function_load_with_an_open_quote() {
    check_load("#!lua name=\"open", INVALID_METADATA);
    check_load("#!lua name='open", INVALID_METADATA);
}

#[test]
fn function_load_with_name_in_capitals() {
    check_load("#!lua NAME=capitals", &bulk(b"capitals"));
}

#[test]
fn function_load_without_a_second_line() {
    for line in ["#!lua name=short", "#!lua", "#!", "#!nope name=short"] {
        check_words(&["FUNCTION", "LOAD", line], INVALID_METADATA);
    }
}

#[test]
fn function_load_with_an_empty_engine() {
    check_load("#!", b"-ERR Library name was not given\r\n");
    check_load("#! name=empty", b"-ERR Engine '' not found\r\n");
    check_load("#!'' name=empty", b"-ERR Engine '' not found\r\n");
    check_load(
        "#! lua name=empty",
        b"-ERR Invalid metadata value given: lua\r\n",
    );
}

#[test]
fn eval_with_quoted_flags() {
    for flags in ["flags=\"no-writes\"", "flags='no-writes'", "flags=\"\""] {
        check_eval(&format!("#!lua {flags}\nreturn 1"), b":1\r\n");
    }
    check_eval("#!lua \"flags=no-writes\"\nreturn 1", b":1\r\n");
}

#[test]
fn eval_with_an_open_quote() {
    check_eval(
        "#!lua flags=\"no-writes\nreturn 1",
        b"-ERR Invalid engine in script shebang\r\n",
    );
}

#[test]
fn call_is_missing_while_code_is_loaded() {
    check_missing_while_loading(&[
        ("redis.call('ping')", "call"),
        ("redis.pcall('ping')", "pcall"),
        ("server.call('ping')", "call"),
    ]);
}

#[test]
fn setresp_is_missing_while_code_is_loaded() {
    check_missing_while_loading(&[
        ("redis.setresp(3)", "setresp"),
        ("redis.setresp()", "setresp"),
    ]);
}

#[test]
fn math_is_missing_while_code_is_loaded() {
    check_missing_while_loading(&[
        ("math.random()", "math"),
        ("math.floor(1)", "math"),
        ("local x = math.pi", "math"),
    ]);
}

#[test]
fn other_functions_of_redis_are_missing_while_code_is_loaded() {
    check_missing_while_loading(&[
        ("redis.sha1hex('a')", "sha1hex"),
        ("redis.set_repl(1)", "set_repl"),
        ("redis.error_reply('x')", "error_reply"),
        ("redis.status_reply('x')", "status_reply"),
        ("redis.acl_check_cmd('get', 'a')", "acl_check_cmd"),
        ("redis.replicate_commands()", "replicate_commands"),
        ("local x = redis.REPL_ALL", "REPL_ALL"),
        ("local x = redis.nope", "nope"),
    ]);
}

#[test]
fn other_libraries_are_missing_while_code_is_loaded() {
    check_missing_while_loading(&[
        ("string.rep('a', 2)", "string"),
        ("table.concat({})", "table"),
        ("cjson.encode({})", "cjson"),
        ("cmsgpack.pack(1)", "cmsgpack"),
        ("bit.tobit(1)", "bit"),
        ("struct.pack('i', 1)", "struct"),
        ("os.clock()", "os"),
    ]);
}

#[test]
fn functions_of_lua_are_missing_while_code_is_loaded() {
    check_missing_while_loading(&[
        ("tostring(1)", "tostring"),
        ("error('x')", "error"),
        ("pcall(redis.call, 'ping')", "pcall"),
        ("loadstring('return 1')()", "loadstring"),
        ("local x = getmetatable(_G)", "getmetatable"),
    ]);
}

#[test]
fn touch_in_a_script_changes_the_idle_time() {
    let script = "return redis.call('touch', KEYS[1])";
    check_touch("touched_by_call", &["EVAL", script, "1", "touched_by_call"]);
}

#[test]
fn touch_in_pcall_changes_the_idle_time() {
    let script = "return redis.pcall('touch', KEYS[1])";
    check_touch(
        "touched_by_pcall",
        &["EVAL", script, "1", "touched_by_pcall"],
    );
}

#[test]
fn touch_in_a_function_changes_the_idle_time() {
    let code = "#!lua name=touching\nredis.register_function('touching', \
                function(keys) return redis.call('touch', keys[1]) end)";
    check_words(&["FUNCTION", "LOAD", "REPLACE", code], &bulk(b"touching"));
    check_touch(
        "touched_by_function",
        &["FCALL", "touching", "1", "touched_by_function"],
    );
}
