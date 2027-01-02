use support::{bulk, exchange, on_connection, request};

fn check(script: &str, reply: &[u8]) {
    let eval = request(&[b"EVAL", script.as_bytes(), b"0"]);
    on_connection(|connection| exchange(connection, &eval, reply));
}

fn check_refused(argument: &str, problem: &str) {
    let script = format!("string.dump({argument})");
    let reply = format!("-ERR user_script:1: {problem} script: on @user_script:1.\r\n");
    check(&script, reply.as_bytes());
}

#[test]
fn a_dumped_function_is_a_text() {
    let script = "local text = string.dump(function() return 1 end, true)
        return type(text) .. ' ' .. string.byte(text) .. string.sub(text, 2, 4)";
    check(script, &bulk(b"string 27Lua"));
}

#[test]
fn a_dumped_function_cannot_be_loaded() {
    check_call("loadstring(string.dump(function() return 1 end))()");
    check_call("loadstring(string.dump(function() return 1 end), 'name')()");
}

#[test]
fn a_dumped_function_cannot_be_loaded_in_parts() {
    let script = "local text = string.dump(function() return 1 end)
        local run, problem = load(function()
            local part = text
            text = nil
            return part
        end)
        return tostring(run) .. ' ' .. type(problem)";
    check(script, &bulk(b"nil string"));
}

fn check_call(call: &str) {
    let reply = b"-ERR user_script:1: attempt to call a nil value script: on @user_script:1.\r\n";
    check(&format!("return {call}"), reply);
}

#[test]
fn only_functions_of_lua_can_be_dumped() {
    let start = "bad argument #1 to 'dump' (function expected, got";
    check_refused("", &format!("{start} no value)"));
    check_refused("1", &format!("{start} number)"));
    check_refused("{}", &format!("{start} table)"));
    check_refused("type", "unable to dump given function");
    check_refused("string.dump", "unable to dump given function");
    check_refused("cjson.encode", "unable to dump given function");
}
