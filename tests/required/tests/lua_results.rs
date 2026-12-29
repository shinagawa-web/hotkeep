use support::{array, exchange, on_connection, request, run};

const TOO_MANY: &[u8] =
    b"-ERR user_script:1: too many results to unpack script: on @user_script:1.\r\n";
const NO_ENGINE: &[u8] = b"-ERR Could not find scripting engine 'not-lua'\r\n";
const UNKNOWN_OPTION: &[u8] = b"-ERR Unknown lua shebang option: name=x\r\n";
const UNKNOWN_FLAG: &[u8] = b"-ERR Unexpected flag in script shebang: wrong\r\n";

fn check_eval(script: &str, reply: &[u8]) {
    let eval = request(&[b"EVAL", script.as_bytes(), b"0"]);
    on_connection(|connection| exchange(connection, &eval, reply));
}

fn check_script_load(script: &str, reply: &[u8]) {
    let load = request(&[b"SCRIPT", b"LOAD", script.as_bytes()]);
    on_connection(|connection| exchange(connection, &load, reply));
}

fn load(code: &str) -> Vec<u8> {
    request(&[b"FUNCTION", b"LOAD", code.as_bytes()])
}

fn check_sort(key: &str, script: &str, sorted: &[&str]) {
    on_connection(|connection| {
        run(connection, &format!("SADD {key} c a d b e"), b":5\r\n");
        let eval = request(&[b"EVAL", script.as_bytes(), b"1", key.as_bytes()]);
        exchange(connection, &eval, &array(sorted));
    });
}

#[test]
fn unpack_of_7900_values() {
    check_eval(
        "local t = {} for i = 1, 7900 do t[i] = i end return select('#', unpack(t))",
        b":7900\r\n",
    );
}

#[test]
fn unpack_of_8000_values() {
    check_eval(
        "local t = {} for i = 1, 8000 do t[i] = i end return select('#', unpack(t))",
        TOO_MANY,
    );
}

#[test]
fn eval_refuses_an_unknown_engine() {
    check_eval("#!not-lua\nreturn 1", NO_ENGINE);
}

#[test]
fn eval_refuses_an_unknown_option() {
    check_eval("#!lua name=x\nreturn 1", UNKNOWN_OPTION);
}

#[test]
fn eval_refuses_an_unknown_flag() {
    check_eval("#!lua flags=no-writes,wrong\nreturn 1", UNKNOWN_FLAG);
}

#[test]
fn script_load_refuses_an_unknown_engine() {
    check_script_load("#!not-lua\nreturn 1", NO_ENGINE);
}

#[test]
fn script_load_refuses_an_unknown_option() {
    check_script_load("#!lua name=x\nreturn 1", UNKNOWN_OPTION);
}

#[test]
fn script_load_refuses_an_unknown_flag() {
    check_script_load("#!lua flags=no-writes,wrong\nreturn 1", UNKNOWN_FLAG);
}

#[test]
fn fcall_ignores_the_case_of_names() {
    let code = "#!lua name=called\nredis.register_function('Called', function() return 1 end)";
    on_connection(|connection| {
        exchange(connection, &load(code), b"$6\r\ncalled\r\n");
        run(connection, "FCALL cALLED 0", b":1\r\n");
    });
}

#[test]
fn fcall_ro_ignores_the_case_of_names() {
    let code = "#!lua name=reads\nredis.register_function{function_name = 'Reads', \
        callback = function() return 1 end, flags = {'no-writes'}}";
    on_connection(|connection| {
        exchange(connection, &load(code), b"$5\r\nreads\r\n");
        run(connection, "FCALL_RO rEADS 0", b":1\r\n");
    });
}

#[test]
fn second_library_with_a_name_in_another_case() {
    let first = "#!lua name=first\nredis.register_function('Taken', function() end)";
    let second = "#!lua name=second\nredis.register_function('taken', function() end)";
    on_connection(|connection| {
        exchange(connection, &load(first), b"$5\r\nfirst\r\n");
        exchange(
            connection,
            &load(second),
            b"-ERR Function taken already exists\r\n",
        );
    });
}

#[test]
fn one_library_with_a_name_in_two_cases() {
    let code = "#!lua name=twice\nredis.register_function('twice', function() end) \
        redis.register_function('TWICE', function() end)";
    let reply = b"-ERR Function already exists in the library\r\n";
    on_connection(|connection| exchange(connection, &load(code), reply));
}

#[test]
fn sort_of_a_set_without_order() {
    check_sort(
        "lua:sort",
        "return redis.call('sort', KEYS[1], 'by', '_')",
        &["a", "b", "c", "d", "e"],
    );
}

#[test]
fn sort_of_a_set_without_order_descending() {
    check_sort(
        "lua:sort:desc",
        "return redis.call('sort', KEYS[1], 'by', '_', 'desc')",
        &["e", "d", "c", "b", "a"],
    );
}

#[test]
fn sort_ro_of_a_set_without_order() {
    check_sort(
        "lua:sort_ro",
        "return redis.call('sort_ro', KEYS[1], 'by', '_', 'limit', 1, 3)",
        &["b", "c", "d"],
    );
}

#[test]
fn function_list_refuses_withcode_twice() {
    on_connection(|connection| {
        run(
            connection,
            "FUNCTION LIST WITHCODE WITHCODE",
            b"-ERR Unknown argument WITHCODE\r\n",
        );
    });
}

#[test]
fn cjson_encode_keep_buffer() {
    check_eval(
        "return {cjson.encode_keep_buffer(), cjson.encode_keep_buffer(true)}",
        b"*2\r\n:1\r\n:1\r\n",
    );
}

#[test]
fn redis_version() {
    check_eval("return redis.REDIS_VERSION", b"$5\r\n7.2.4\r\n");
}

#[test]
fn redis_version_num() {
    check_eval("return redis.REDIS_VERSION_NUM", b":459268\r\n");
}

#[test]
fn valkey_version() {
    check_eval("return server.VALKEY_VERSION", b"$5\r\n9.2.2\r\n");
}

#[test]
fn valkey_version_num() {
    check_eval("return server.VALKEY_VERSION_NUM", b":590338\r\n");
}

#[test]
fn repl_constants() {
    check_eval(
        "return {redis.REPL_ALL, redis.REPL_AOF, redis.REPL_REPLICA, redis.REPL_SLAVE, \
            redis.REPL_NONE}",
        b"*5\r\n:3\r\n:1\r\n:2\r\n:2\r\n:0\r\n",
    );
}

#[test]
fn set_repl() {
    check_eval("return redis.set_repl(redis.REPL_ALL)", b"$-1\r\n");
}

#[test]
fn set_repl_with_a_wrong_number() {
    check_eval(
        "return redis.set_repl(99)",
        b"-ERR Invalid replication flags. Use REPL_AOF, REPL_REPLICA, REPL_ALL or REPL_NONE. \
            script: on @user_script:1.\r\n",
    );
}

#[test]
fn acl_check_cmd() {
    check_eval("return redis.acl_check_cmd('get', 'a')", b":1\r\n");
}

#[test]
fn acl_check_cmd_with_an_unknown_command() {
    check_eval(
        "return redis.acl_check_cmd('nope')",
        b"-ERR Invalid command passed to server.acl_check_cmd() script: on @user_script:1.\r\n",
    );
}

#[test]
fn breakpoint() {
    check_eval("return redis.breakpoint()", b"$-1\r\n");
}

#[test]
fn debug() {
    check_eval("return redis.debug('a', 1)", b"$-1\r\n");
}

#[test]
fn pairs_of_os_lists_clock() {
    check_eval(
        "local names = {} for name in pairs(os) do names[#names + 1] = name end return names",
        b"*1\r\n$5\r\nclock\r\n",
    );
}
