use support::{Connection, bulk, exchange, on_connection, request, start_server};

// Each script puts the usual settings back: on Valkey they would last for the next script.
const START: &str = "
local function usual()
    cjson.encode_max_depth(1000)
    cjson.decode_max_depth(1000)
    cjson.encode_number_precision(14)
    cjson.encode_sparse_array(false, 2, 10)
    cjson.encode_invalid_numbers(false)
    cjson.decode_invalid_numbers(true)
    cjson.encode_keep_buffer(true)
end
local found = {}
local function show(run, ...)
    local values = {pcall(run, ...)}
    for place = 1, #values do
        values[place] = tostring(values[place])
    end
    found[#found + 1] = table.concat(values, ' ', 2)
end
local function fail(run)
    local _, problem = pcall(run)
    found[#found + 1] = (string.gsub(tostring(problem), '^user_script:%d+: ', ''))
end
usual()
";
const END: &str = "\nusual()\nreturn table.concat(found, '\\n')";

fn eval(connection: &mut Connection, script: &str, lines: &[&str]) {
    let script = format!("{START}{script}{END}");
    let eval = request(&[b"EVAL", script.as_bytes(), b"0"]);
    exchange(connection, &eval, &bulk(lines.join("\n").as_bytes()));
}

fn check(script: &str, lines: &[&str]) {
    on_connection(|connection| eval(connection, script, lines));
}

fn check_whole(name: &str, usual: &str, most: &str) {
    let script = format!(
        "local set = cjson.{name}
        show(set)
        show(set, nil)
        show(set, 5)
        show(set)
        show(set, '7')
        show(set, 2.7)
        show(set)
        fail(function() cjson.{name}(0) end)
        fail(function() cjson.{name}(-1) end)
        fail(function() cjson.{name}(2147483648) end)
        fail(function() cjson.{name}(0/0) end)
        fail(function() cjson.{name}('x') end)
        fail(function() cjson.{name}({{}}) end)
        fail(function() cjson.{name}(true) end)
        fail(function() cjson.{name}(5, 6) end)
        show(set)"
    );
    let start = format!("bad argument #1 to '{name}'");
    let range = format!("{start} (expected integer between 1 and {most})");
    let kinds = ["string", "table", "boolean"];
    let wrong = kinds.map(|kind| format!("{start} (number expected, got {kind})"));
    let many = format!("bad argument #2 to '{name}' (found too many arguments)");
    let lines = [
        usual, usual, "5", "5", "7", "2", "2", &range, &range, &range, &range, &wrong[0],
        &wrong[1], &wrong[2], &many, "2",
    ];
    check(&script, &lines);
}

fn check_option(name: &str, usual: &str, null: &str) {
    let script = format!(
        "local set = cjson.{name}
        show(set)
        show(set, nil)
        show(set, true)
        show(set, false)
        show(set)
        show(set, 'on')
        show(set, 'off')
        fail(function() return cjson.{name}('null') end)
        fail(function() return cjson.{name}('ON') end)
        fail(function() return cjson.{name}(5) end)
        fail(function() return cjson.{name}({{}}) end)
        fail(function() return cjson.{name}(true, 2) end)"
    );
    let start = format!("bad argument #1 to '{name}'");
    let null = null.replace("START", &start);
    let wrong = ["ON", "5"].map(|option| format!("{start} (invalid option '{option}')"));
    let table = format!("{start} (string expected, got table)");
    let many = format!("bad argument #2 to '{name}' (found too many arguments)");
    let lines = [
        usual, usual, "true", "false", "false", "true", "false", &null, &wrong[0], &wrong[1],
        &table, &many,
    ];
    check(&script, &lines);
}

#[test]
fn encode_max_depth_answers_the_depth() {
    check_whole("encode_max_depth", "1000", "2147483647");
}

#[test]
fn decode_max_depth_answers_the_depth() {
    check_whole("decode_max_depth", "1000", "2147483647");
}

#[test]
fn encode_number_precision_answers_the_digits() {
    check_whole("encode_number_precision", "14", "14");
}

#[test]
fn encode_invalid_numbers_answers_the_option() {
    check_option("encode_invalid_numbers", "false", "null");
}

#[test]
fn decode_invalid_numbers_answers_the_option() {
    let null = "START (invalid option 'null')";
    check_option("decode_invalid_numbers", "true", null);
}

#[test]
fn encode_keep_buffer_answers_the_option() {
    let null = "START (invalid option 'null')";
    check_option("encode_keep_buffer", "true", null);
}

#[test]
fn encode_sparse_array_answers_three_values() {
    check(
        "local set = cjson.encode_sparse_array
        show(set)
        show(set, true)
        show(set, nil, 3)
        show(set, 'off', nil, 4)
        show(set, true, 0, 0)
        fail(function() cjson.encode_sparse_array(5) end)
        fail(function() cjson.encode_sparse_array('null') end)
        fail(function() cjson.encode_sparse_array(true, 'x') end)
        fail(function() cjson.encode_sparse_array(false, 1, {}) end)
        fail(function() cjson.encode_sparse_array(true, 2, -1) end)
        fail(function() cjson.encode_sparse_array(true, 2, 3, 4) end)
        show(set)",
        &[
            "false 2 10",
            "true 2 10",
            "true 3 10",
            "false 3 4",
            "true 0 0",
            "bad argument #1 to 'encode_sparse_array' (invalid option '5')",
            "bad argument #1 to 'encode_sparse_array' (invalid option 'null')",
            "bad argument #2 to 'encode_sparse_array' (number expected, got string)",
            "bad argument #3 to 'encode_sparse_array' (number expected, got table)",
            "bad argument #1 to 'encode_sparse_array' (expected integer between 0 and 2147483647)",
            "bad argument #4 to 'encode_sparse_array' (found too many arguments)",
            "true 2 0",
        ],
    );
}

#[test]
fn the_depth_limits_what_is_written_and_read() {
    check(
        r#"cjson.encode_max_depth(1)
        show(cjson.encode, {1})
        show(cjson.encode, {{}})
        show(cjson.encode, {a = {b = 1}})
        cjson.encode_max_depth(2)
        show(cjson.encode, {{}})
        show(cjson.encode, {{{}}})
        cjson.decode_max_depth(1)
        show(function() return #cjson.decode("[4]") end)
        show(cjson.decode, "[[]]")
        show(cjson.decode, '{"a":{}}')"#,
        &[
            "[1]",
            "Cannot serialise, excessive nesting (2)",
            "Cannot serialise, excessive nesting (2)",
            "[{}]",
            "Cannot serialise, excessive nesting (3)",
            "1",
            "Found too many nested data structures (2) at character 2",
            "Found too many nested data structures (2) at character 6",
        ],
    );
}

#[test]
fn a_high_limit_lets_deep_tables_through_until_they_are_far_too_deep() {
    check(
        "cjson.encode_max_depth(2147483647)
        cjson.decode_max_depth(2147483647)
        local function nested(depth) return string.rep('[', depth) .. string.rep(']', depth) end
        show(function() return #cjson.encode(cjson.decode(nested(1900))) end)
        show(function()
            local _, problem = pcall(cjson.decode, nested(9000))
            return string.match(problem, '^[%a ]+')
        end)
        show(function()
            local deep = {}
            for _ = 1, 9000 do deep = {deep} end
            local _, problem = pcall(cjson.encode, deep)
            return string.match(problem, '^[%a, ]+')
        end)",
        &[
            "3800",
            "Found too many nested data structures ",
            "Cannot serialise, excessive nesting ",
        ],
    );
}

#[test]
fn the_precision_counts_for_values_and_names() {
    check(
        "local numbers = {0.1, 1/3, 1e15, 123456, 1e100, -0.5, 1000, 999}
        for _, digits in ipairs({1, 3, 6, 14}) do
            cjson.encode_number_precision(digits)
            show(cjson.encode, numbers)
        end
        cjson.encode_number_precision(3)
        show(cjson.encode, {[0.123456] = 1})
        show(cjson.encode, {[-123456] = 'x'})",
        &[
            "[0.1,0.3,1e+15,1e+05,1e+100,-0.5,1e+03,1e+03]",
            "[0.1,0.333,1e+15,1.23e+05,1e+100,-0.5,1e+03,999]",
            "[0.1,0.333333,1e+15,123456,1e+100,-0.5,1000,999]",
            "[0.1,0.33333333333333,1e+15,123456,1e+100,-0.5,1000,999]",
            r#"{"0.123":1}"#,
            r#"{"-1.23e+05":"x"}"#,
        ],
    );
}

#[test]
fn a_sparse_array_is_refused_or_becomes_an_object() {
    check(
        "local lists = {{[3] = 1}, {[5] = 1}, {[11] = 1}, {1, 2, 3}}
        local function write(...)
            cjson.encode_sparse_array(...)
            local shown = {}
            for place, list in ipairs(lists) do
                local fine, text = pcall(cjson.encode, list)
                shown[place] = fine and text or 'refused'
            end
            show(table.concat, shown, ' ')
        end
        write(false, 2, 3)
        write(true, 2, 3)
        write(true, 1, 0)
        write(false, 1, 4)
        write(false, 0, 3)
        cjson.encode_sparse_array(false, 1, 0)
        show(cjson.encode, {[3] = 1})",
        &[
            "[null,null,1] refused refused [1,2,3]",
            r#"[null,null,1] {"5":1} {"11":1} [1,2,3]"#,
            r#"{"3":1} {"5":1} {"11":1} [1,2,3]"#,
            "[null,null,1] refused refused [1,2,3]",
            "[null,null,1] [null,null,null,null,1] \
             [null,null,null,null,null,null,null,null,null,null,1] [1,2,3]",
            "Cannot serialise table: excessively sparse array",
        ],
    );
}

#[test]
fn numbers_without_an_end_are_written_as_the_option_says() {
    let refused = "Cannot serialise number: must not be NaN or Inf";
    check(
        "local numbers = {0/0, -(0/0), 1/0, -1/0, 1}
        show(cjson.encode, numbers)
        show(cjson.encode, {[1/0] = 1})
        cjson.encode_invalid_numbers(true)
        show(cjson.encode, numbers)
        show(cjson.encode, {[1/0] = 1})
        cjson.encode_invalid_numbers('null')
        show(cjson.encode, numbers)
        show(cjson.encode, {[1/0] = 1})",
        &[
            refused,
            refused,
            "[nan,nan,inf,-inf,1]",
            r#"{"inf":1}"#,
            "[null,null,null,null,1]",
            r#"{"null":1}"#,
        ],
    );
}

#[test]
fn unusual_numbers_are_read_only_when_allowed() {
    check(
        "local function read(...)
            for _, text in ipairs({...}) do show(cjson.decode, text) end
        end
        read('inf', '0x10', '+1', '01', '+x')
        cjson.decode_invalid_numbers(false)
        read('0', '-0.5', '10', '1e5', '0e1')
        read('inf', 'nan', '-inf', '0x10', '-0X1', '+1', '01', '-00', '-', '[0x1]', '{01:1}')",
        &[
            "inf",
            "16",
            "1",
            "1",
            "Expected value but found invalid number at character 1",
            "0",
            "-0.5",
            "10",
            "100000",
            "0",
            "Expected value but found invalid token at character 1",
            "Expected value but found invalid token at character 1",
            "Expected value but found invalid number at character 1",
            "Expected value but found invalid number at character 1",
            "Expected value but found invalid number at character 1",
            "Expected value but found invalid token at character 1",
            "Expected value but found invalid number at character 1",
            "Expected value but found invalid number at character 1",
            "Expected value but found invalid number at character 1",
            "Expected value but found invalid number at character 2",
            "Expected object key string but found invalid number at character 2",
        ],
    );
}

#[test]
fn a_new_cjson_has_settings_of_its_own() {
    check(
        "cjson.encode_max_depth(5)
        local one, other = cjson.new(), cjson.new()
        show(one.encode_max_depth)
        one.encode_max_depth(1)
        one.encode_invalid_numbers('null')
        show(one.encode, {{}})
        show(other.encode, {{}})
        show(one.encode, {1/0})
        show(cjson.encode, {1/0})
        show(one.new().encode_max_depth)
        show(cjson.encode_max_depth)
        show(function() return one.null == cjson.null and one.reset == nil end)
        show(function() one.encode = 7 return one.encode end)
        fail(function() other.encode() end)
        fail(function() cjson.new = 1 end)
        show(function() return type(cjson.decode_array_with_array_mt) end)",
        &[
            "1000",
            "Cannot serialise, excessive nesting (2)",
            "[{}]",
            "[null]",
            "Cannot serialise number: must not be NaN or Inf",
            "1000",
            "5",
            "true",
            "7",
            "bad argument #1 to 'encode' (expected 1 argument)",
            "Attempt to modify a readonly table",
            "nil",
        ],
    );
}

#[test]
fn a_function_has_the_usual_settings_after_a_script_changed_them() {
    let server = start_server();
    let mut connection = server.connect("changes: ");
    let code = "#!lua name=settings
        redis.register_function('settings', function()
            return cjson.encode({1/3, cjson.encode_max_depth(), cjson.decode_max_depth()})
        end)";
    let load = request(&[b"FUNCTION", b"LOAD", code.as_bytes()]);
    exchange(&mut connection, &load, &bulk(b"settings"));
    let change = "cjson.encode_number_precision(3)
        cjson.decode_max_depth(5)
        return cjson.encode({1/3, cjson.encode_max_depth(7)})";
    let change = request(&[b"EVAL", change.as_bytes(), b"0"]);
    let call = request(&[b"FCALL", b"settings", b"0"]);
    for _ in 0..3 {
        exchange(&mut connection, &change, &bulk(b"[0.333,7]"));
        exchange(
            &mut connection,
            &call,
            &bulk(b"[0.33333333333333,1000,1000]"),
        );
    }
}
