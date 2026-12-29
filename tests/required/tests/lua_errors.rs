use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, exchange, on_connection, request, run, start_server};

const NOT_ALLOWED: &[u8] =
    b"-ERR This Valkey command is not allowed from script script: on @user_script:1.\r\n";

fn check_eval(script: &str, reply: &[u8]) {
    let eval = request(&[b"EVAL", script.as_bytes(), b"0"]);
    on_connection(|connection| exchange(connection, &eval, reply));
}

fn load(connection: &mut Connection, code: &str, reply: &[u8]) {
    let load = request(&[b"FUNCTION", b"LOAD", code.as_bytes()]);
    exchange(connection, &load, reply);
}

fn check_register(name: &str, arguments: &str, reply: &str) {
    let code = format!("#!lua name={name}\nredis.register_function({arguments})");
    on_connection(|connection| load(connection, &code, reply.as_bytes()));
}

fn check_refused(arguments: &str, text: &str) {
    let reply = format!("-ERR Error registering functions: ERR {text}\r\n");
    check_register("refused", arguments, &reply);
}

fn check_restore(bytes: &[u8], reply: &[u8]) {
    let restore = request(&[b"FUNCTION", b"RESTORE", bytes]);
    on_connection(|connection| exchange(connection, &restore, reply));
}

fn check_line(line: &str, reply: &[u8]) {
    on_connection(|connection| run(connection, line, reply));
}

fn check_killed(call: &[&[u8]], kill: &str, reply: &[u8]) {
    let server = start_server();
    let mut runner = server.connect("runner: ");
    let mut other = server.connect("other: ");
    run(&mut other, "CONFIG SET busy-reply-threshold 10", OK);
    let code = "#!lua name=endless\nredis.register_function{function_name = 'endless', \
        flags = {'no-writes'}, callback = function() while true do end end}";
    load(&mut other, code, b"$7\r\nendless\r\n");
    runner.send(&request(call));
    sleep(Duration::from_millis(300));
    run(&mut other, kill, OK);
    runner.expect_reply(reply);
}

#[test]
fn sha1hex_without_argument() {
    check_eval(
        "return redis.sha1hex()",
        b"-ERR wrong number of arguments script: on @user_script:1.\r\n",
    );
}

#[test]
fn sha1hex_with_two_arguments() {
    check_eval(
        "return redis.sha1hex(1, 2)",
        b"-ERR wrong number of arguments script: on @user_script:1.\r\n",
    );
}

#[test]
fn error_with_a_text() {
    check_eval(
        "error('x')",
        b"-ERR user_script:1: x script: on @user_script:1.\r\n",
    );
}

#[test]
fn error_on_the_third_line() {
    check_eval(
        "\n\nerror('x')",
        b"-ERR user_script:3: x script: on @user_script:3.\r\n",
    );
}

#[test]
fn error_with_err_in_a_table() {
    check_eval("error({err = 'x'})", b"-x script: on @user_script:1.\r\n");
}

#[test]
fn error_with_an_empty_table() {
    check_eval(
        "error({})",
        b"-ERR unknown error script: on @user_script:1.\r\n",
    );
}

#[test]
fn error_without_a_value() {
    check_eval("error()", b"-ERR nil script: on @user_script:1.\r\n");
}

#[test]
fn error_of_lua() {
    check_eval(
        "return nil .. 'a'",
        b"-ERR user_script:1: attempt to concatenate a nil value script: on @user_script:1.\r\n",
    );
}

#[test]
fn error_of_an_unknown_variable() {
    check_eval("return unknown", b"-ERR user_script:1: Script attempted to access nonexistent global variable 'unknown' script: on @user_script:1.\r\n");
}

#[test]
fn error_of_a_new_variable() {
    check_eval(
        "x = 1",
        b"-ERR user_script:1: Attempt to modify a readonly table script: on @user_script:1.\r\n",
    );
}

#[test]
fn error_of_call_without_a_command() {
    check_eval(
        "return redis.call()",
        b"-ERR Please specify at least one argument for this call script: on @user_script:1.\r\n",
    );
}

#[test]
fn error_of_an_unknown_command() {
    check_eval(
        "return redis.call('nope')",
        b"-ERR Unknown command called from script script: on @user_script:1.\r\n",
    );
}

#[test]
fn error_of_a_command_without_its_key() {
    check_eval(
        "return redis.call('get')",
        b"-ERR Wrong number of args calling command from script script: on @user_script:1.\r\n",
    );
}

#[test]
fn error_reply_with_only_a_dash() {
    check_eval("return redis.error_reply('-')", b"-ERR \r\n");
}

#[test]
fn setmetatable_of_the_globals() {
    check_eval(
        "setmetatable(_G, {})",
        b"-ERR Attempt to modify a readonly table script: on @user_script:1.\r\n",
    );
}

#[test]
fn error_of_a_wrong_type() {
    on_connection(|connection| {
        run(connection, "SET lua:text a", OK);
        let script = b"return redis.call('lpush', KEYS[1], 'a')";
        exchange(connection, &request(&[b"EVAL", script, b"1", b"lua:text"]), b"-WRONGTYPE Operation against a key holding the wrong kind of value script: on @user_script:1.\r\n");
    });
}

#[test]
fn error_in_a_function() {
    let code = "#!lua name=fails\nredis.register_function('fails', function() error('x') end)";
    on_connection(|connection| {
        load(connection, code, b"$5\r\nfails\r\n");
        run(
            connection,
            "FCALL fails 0",
            b"-ERR user_function:2: x script: on @user_function:2.\r\n",
        );
    });
}

#[test]
fn killed_script() {
    check_killed(
        &[b"EVAL", b"while true do end", b"0"],
        "SCRIPT KILL",
        b"-ERR Script killed by user with SCRIPT KILL. script: on @user_script:1.\r\n",
    );
}

#[test]
fn killed_function() {
    check_killed(
        &[b"FCALL", b"endless", b"0"],
        "FUNCTION KILL",
        b"-ERR Script killed by user with FUNCTION KILL. script: on @user_function:2.\r\n",
    );
}

#[test]
fn cluster_reset_in_a_script() {
    check_eval("return redis.call('cluster', 'reset')", NOT_ALLOWED);
}

#[test]
fn function_load_with_too_many_words() {
    check_line(
        "FUNCTION LOAD REPLACE a b",
        b"-ERR Unknown option given: a\r\n",
    );
}

#[test]
fn function_load_with_a_wrong_first_word() {
    check_line(
        "FUNCTION LOAD WRONG a b c",
        b"-ERR Unknown option given: WRONG\r\n",
    );
}

#[test]
fn function_load_with_replace_twice() {
    check_line(
        "FUNCTION LOAD REPLACE REPLACE a",
        b"-ERR Missing library metadata\r\n",
    );
}

#[test]
fn function_flush_with_two_words() {
    check_line(
        "FUNCTION FLUSH SYNC ASYNC",
        b"-ERR unknown subcommand or wrong number of arguments for 'FLUSH'. Try FUNCTION HELP.\r\n",
    );
}

#[test]
fn function_restore_of_a_string() {
    check_restore(
        b"\x00\x01a\x0b\x00\xd6!R\xe8r\xa9\x94=",
        b"-ERR given type is not a function\r\n",
    );
}

#[test]
fn function_restore_of_cut_bytes() {
    check_restore(
        b"\xf5\x0b\x00VH\xc8RyF\xb5-",
        b"-ERR Failed loading library payload\r\n",
    );
}

#[test]
fn function_restore_of_a_text_that_is_no_library() {
    check_restore(
        b"\xf5\x03abc\x0b\x00\x1b\xb2/\xa9i\x16\xab\xb9",
        b"-ERR Missing library metadata\r\n",
    );
}

#[test]
fn function_restore_of_the_old_format() {
    check_restore(
        b"\xf6\x03abc\x0b\x00\x0d\x82(\x8cB\xf0P\x1e",
        b"-ERR Pre-GA function format not supported\r\n",
    );
}

#[test]
fn register_function_without_arguments() {
    check_refused("", "wrong number of arguments to server.register_function");
}

#[test]
fn register_function_with_only_a_name() {
    check_refused(
        "'a'",
        "calling server.register_function with a single argument is only applicable to Lua table (representing named arguments).",
    );
}

#[test]
fn register_function_with_three_arguments() {
    check_refused(
        "'a', function() end, 1",
        "wrong number of arguments to server.register_function",
    );
}

#[test]
fn register_function_with_a_number_as_callback() {
    check_refused(
        "'a', 1",
        "second argument to server.register_function must be a function",
    );
}

#[test]
fn register_function_with_a_table_as_name() {
    check_refused(
        "{}, function() end",
        "first argument to server.register_function must be a string",
    );
}

#[test]
fn register_function_with_an_empty_table() {
    check_refused(
        "{}",
        "server.register_function must get a function name argument",
    );
}

#[test]
fn register_function_without_a_callback() {
    check_refused(
        "{function_name = 'a'}",
        "server.register_function must get a callback argument",
    );
}

#[test]
fn register_function_with_a_table_as_named_name() {
    check_refused(
        "{function_name = {}, callback = function() end}",
        "function_name argument given to server.register_function must be a string",
    );
}

#[test]
fn register_function_with_a_number_as_named_callback() {
    check_refused(
        "{function_name = 'a', callback = 1}",
        "callback argument given to server.register_function must be a function",
    );
}

#[test]
fn register_function_with_an_unknown_argument() {
    check_refused(
        "{function_name = 'a', callback = function() end, other = 1}",
        "unknown argument given to server.register_function",
    );
}

#[test]
fn register_function_with_a_table_as_argument_name() {
    check_refused(
        "{function_name = 'a', callback = function() end, [{}] = 1}",
        "named argument key given to server.register_function is not a string",
    );
}

#[test]
fn register_function_with_a_number_as_flags() {
    check_refused(
        "{function_name = 'a', callback = function() end, flags = 1}",
        "flags argument to server.register_function must be a table representing function flags",
    );
}

#[test]
fn register_function_with_an_unknown_flag() {
    check_refused(
        "{function_name = 'a', callback = function() end, flags = {'x'}}",
        "unknown flag given",
    );
}

#[test]
fn register_function_with_a_table_as_description() {
    check_refused(
        "{function_name = 'a', callback = function() end, description = {}}",
        "description argument given to server.register_function must be a string",
    );
}

#[test]
fn register_function_with_a_wrong_name() {
    check_register(
        "refused",
        "'a b', function() end",
        "-ERR Function names can only contain letters, numbers, or underscores(_) and must be at least one character long\r\n",
    );
}

#[test]
fn register_function_with_a_name_twice() {
    let code = "#!lua name=refused\nredis.register_function('a', function() end) \
        redis.register_function('a', function() end)";
    let reply = b"-ERR Function already exists in the library\r\n";
    on_connection(|connection| load(connection, code, reply));
}

#[test]
fn register_function_with_a_number_as_name() {
    check_register("number", "1, function() end", "$6\r\nnumber\r\n");
}

#[test]
fn register_function_with_a_number_as_description() {
    check_register(
        "described",
        "{function_name = 'described', callback = function() end, description = 1}",
        "$9\r\ndescribed\r\n",
    );
}

#[test]
fn register_function_inside_a_function() {
    let code = "#!lua name=late\nredis.register_function('late', function() \
        redis.register_function('later', function() end) end)";
    on_connection(|connection| {
        load(connection, code, b"$4\r\nlate\r\n");
        run(connection, "FCALL late 0", b"-ERR user_function:2: attempt to call field 'register_function' (a nil value) script: on @user_function:2.\r\n");
    });
}
