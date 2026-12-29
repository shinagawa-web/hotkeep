use support::{Connection, on_connection, request, start_server};

const SHOW: &str = "
local function show_one(value)
    if value == cjson.null then
        return 'null'
    elseif type(value) == 'string' then
        if #value > 200 then
            return #value .. ' bytes ' .. redis.sha1hex(value)
        end
        return '<' .. value .. '>'
    elseif type(value) == 'number' then
        if value ~= value then
            return 'nan'
        end
        local short = string.format('%.14g', value)
        return tonumber(short) == value and short or string.format('%.17g', value)
    elseif type(value) ~= 'table' then
        return type(value) == 'function' and 'function' or tostring(value)
    end
    local parts, others = {}, {}
    for number = 1, #value do
        parts[number] = show_one(value[number])
    end
    for key, item in pairs(value) do
        if type(key) ~= 'number' or key < 1 or key > #parts or key % 1 ~= 0 then
            others[#others + 1] = show_one(key) .. '=' .. show_one(item)
        end
    end
    table.sort(others)
    for _, other in ipairs(others) do
        parts[#parts + 1] = other
    end
    return '{' .. table.concat(parts, ', ') .. '}'
end
local function show(...)
    local parts = {}
    for number = 1, select('#', ...) do
        parts[number] = show_one((select(number, ...)))
    end
    return table.concat(parts, ', ')
end
local function answer(work)
    local fine, value = pcall(work)
    if fine then
        return value
    end
    return 'error: ' .. (type(value) == 'table' and value.err or tostring(value))
end
";

fn receive_text(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let line = String::from_utf8(line).unwrap();
    let length = line
        .strip_prefix('$')
        .and_then(|rest| rest.trim().parse().ok());
    let length: usize = length.unwrap_or_else(|| panic!("expected a text, received {line:?}"));
    let text = connection.receive_exactly(length + 2);
    text[..length].escape_ascii().to_string()
}

fn without_place(text: &str) -> String {
    let rest = text.strip_prefix("error: user_script:");
    match rest.and_then(|rest| rest.split_once(": ")) {
        Some((_, words)) => format!("error: {words}"),
        None => text.into(),
    }
}

fn check_on(connection: &mut Connection, cases: &[(&str, &str)]) {
    for (case, expected) in cases {
        let values = if case.starts_with("local ") {
            format!("(function() {case} end)()")
        } else {
            case.to_string()
        };
        let script = format!("{SHOW}return answer(function() return show({values}) end)");
        connection.send(&request(&[b"EVAL", script.as_bytes(), b"0"]));
        let received = without_place(&receive_text(connection));
        assert_eq!(received, *expected, "{case}");
    }
}

fn check_values(cases: &[(&str, &str)]) {
    on_connection(|connection| check_on(connection, cases));
}

#[test]
fn json_writes_numbers_and_texts() {
    check_values(&[
        (
            "cjson.encode({0, tonumber('-0'), 1, -1, 1.5, -2.25, 0.1, 1/3, 100, 1e14, 1e15, 1e100, 1e-7, 2^53, 2^63, 123456789012345678})",
            "<[0,-0,1,-1,1.5,-2.25,0.1,0.33333333333333,100,1e+14,1e+15,1e+100,1e-07,9.007199254741e+15,9.2233720368548e+18,1.2345678901235e+17]>",
        ),
        ("cjson.encode(5)", "<5>"),
        ("cjson.encode('x')", r#"<\"x\">"#),
        ("cjson.encode(true)", "<true>"),
        ("cjson.encode(false)", "<false>"),
        ("cjson.encode(nil)", "<null>"),
        ("cjson.encode(cjson.null)", "<null>"),
        ("cjson.encode('')", r#"<\"\">"#),
        (
            r#"cjson.encode('"\\/\b\f\n\r\t')"#,
            r#"<\"\\\"\\\\\\/\\b\\f\\n\\r\\t\">"#,
        ),
        (
            r"cjson.encode('\0\1\2\3\4\5\6\7\11\14\15\16\17\18\19\20\21\22\23\24\25\26\27\28\29\30\31\127')",
            r#"<\"\\u0000\\u0001\\u0002\\u0003\\u0004\\u0005\\u0006\\u0007\\u000b\\u000e\\u000f\\u0010\\u0011\\u0012\\u0013\\u0014\\u0015\\u0016\\u0017\\u0018\\u0019\\u001a\\u001b\\u001c\\u001d\\u001e\\u001f\\u007f\">"#,
        ),
        (
            r"cjson.encode('\195\169\226\130\172\240\159\152\128')",
            r#"<\"\xc3\xa9\xe2\x82\xac\xf0\x9f\x98\x80\">"#,
        ),
        (r"cjson.encode('\255\192\128')", r#"<\"\xff\xc0\x80\">"#),
        (
            "cjson.encode(('a'):rep(5000))",
            "5002 bytes 1ecf77edbae706bb76320d04f400dd09ec0d6545",
        ),
    ]);
}

#[test]
fn json_writes_tables() {
    check_values(&[
        ("cjson.encode({})", "<{}>"),
        (
            "cjson.encode({{}, {{}}, {a = {}}})",
            r#"<[{},[{}],{\"a\":{}}]>"#,
        ),
        ("cjson.encode({1, 2, nil, 4})", "<[1,2,null,4]>"),
        (
            "cjson.encode({[1] = 'a', [3] = 'c'})",
            r#"<[\"a\",null,\"c\"]>"#,
        ),
        ("cjson.encode({[3] = 'c'})", r#"<[null,null,\"c\"]>"#),
        (
            "cjson.encode({[12] = 'c'})",
            "error: Cannot serialise table: excessively sparse array",
        ),
        ("cjson.encode({[0] = 'a'})", r#"<{\"0\":\"a\"}>"#),
        ("cjson.encode({[-1] = 'a'})", r#"<{\"-1\":\"a\"}>"#),
        ("cjson.encode({[1.5] = 'a'})", r#"<{\"1.5\":\"a\"}>"#),
        ("cjson.encode({['1'] = 'a'})", r#"<{\"1\":\"a\"}>"#),
        ("cjson.encode({[''] = 1})", r#"<{\"\":1}>"#),
        (
            r#"cjson.encode({['a"\n/'] = false})"#,
            r#"<{\"a\\\"\\n\\/\":false}>"#,
        ),
        (
            "cjson.encode({a = {b = {c = {1, {d = cjson.null}}}}})",
            r#"<{\"a\":{\"b\":{\"c\":[1,{\"d\":null}]}}}>"#,
        ),
        (
            "local t = {} for i = 1, 1000 do t[i] = i end return cjson.encode(t)",
            "3894 bytes 9e9686b515c7346c9b442fe35e1e40fd5fd20365",
        ),
        (
            "local t = {1, 2, x = 3} local r = cjson.decode(cjson.encode(t)) return r",
            "{<1>=1, <2>=2, <x>=3}",
        ),
        (
            "local t = 1 for i = 1, 1000 do t = {t} end return #cjson.encode(t)",
            "2001",
        ),
        (
            "local t = 1 for i = 1, 1001 do t = {t} end return cjson.encode(t)",
            "error: Cannot serialise, excessive nesting (1001)",
        ),
    ]);
}

#[test]
fn json_refuses_values() {
    check_values(&[
        (
            "cjson.encode()",
            r"error: bad argument #1 to \'encode\' (expected 1 argument)",
        ),
        (
            "cjson.encode(1, 2)",
            r"error: bad argument #1 to \'encode\' (expected 1 argument)",
        ),
        (
            "cjson.encode(1/0)",
            "error: Cannot serialise number: must not be NaN or Inf",
        ),
        (
            "cjson.encode(-1/0)",
            "error: Cannot serialise number: must not be NaN or Inf",
        ),
        (
            "cjson.encode(0/0)",
            "error: Cannot serialise number: must not be NaN or Inf",
        ),
        (
            "cjson.encode({1/0})",
            "error: Cannot serialise number: must not be NaN or Inf",
        ),
        (
            "cjson.encode(tostring)",
            "error: Cannot serialise function: type not supported",
        ),
        (
            "cjson.encode({function() end})",
            "error: Cannot serialise function: type not supported",
        ),
        (
            "cjson.encode({[true] = 1})",
            "error: Cannot serialise boolean: table key must be a number or string",
        ),
        (
            "cjson.encode({[{}] = 1})",
            "error: Cannot serialise table: table key must be a number or string",
        ),
        (
            "cjson.encode({[1] = 1, [1000] = 2})",
            "error: Cannot serialise table: excessively sparse array",
        ),
        (
            "local t = {} t[1] = t return cjson.encode(t)",
            "error: Cannot serialise, excessive nesting (1001)",
        ),
    ]);
}

#[test]
fn json_reads_texts() {
    check_values(&[
        (
            r#"cjson.decode([["\"\\\/\b\f\n\r\t"]])"#,
            r#"<\"\\/\x08\x0c\n\r\t>"#,
        ),
        (
            r#"cjson.decode([["\u0041\u00e9\u20AC\u0000\u001f\u007F"]])"#,
            r"<A\xc3\xa9\xe2\x82\xac\x00\x1f\x7f>",
        ),
        (
            r#"cjson.decode([["\ud83d\ude00\uD834\uDD1E\udbff\udfff"]])"#,
            r"<\xf0\x9f\x98\x80\xf0\x9d\x84\x9e\xf4\x8f\xbf\xbf>",
        ),
        (
            r#"cjson.decode([["\u07ff\u0800\uffff\ud800\udc00"]])"#,
            r"<\xdf\xbf\xe0\xa0\x80\xef\xbf\xbf\xf0\x90\x80\x80>",
        ),
        (
            r#"cjson.decode([["\ud83d"]])"#,
            "error: Expected value but found invalid unicode escape code at character 2",
        ),
        (
            r#"cjson.decode([["\ud83dx"]])"#,
            "error: Expected value but found invalid unicode escape code at character 2",
        ),
        (
            r#"cjson.decode([["\ud83d\u0041"]])"#,
            "error: Expected value but found invalid unicode escape code at character 2",
        ),
        (
            r#"cjson.decode([["\ude00"]])"#,
            "error: Expected value but found invalid unicode escape code at character 2",
        ),
        (
            r#"cjson.decode([["\u12"]])"#,
            "error: Expected value but found invalid unicode escape code at character 2",
        ),
        (
            r#"cjson.decode([["\u12g4"]])"#,
            "error: Expected value but found invalid unicode escape code at character 2",
        ),
        (
            r#"cjson.decode([["\x41"]])"#,
            "error: Expected value but found invalid escape code at character 2",
        ),
        (
            r#"cjson.decode([["\'"]])"#,
            "error: Expected value but found invalid escape code at character 2",
        ),
        (r#"cjson.decode('"a\nb"')"#, r"<a\nb>"),
        (
            r#"cjson.decode('"a\0b"')"#,
            "error: Expected value but found unexpected end of string at character 3",
        ),
        (r#"cjson.decode('"\255\200"')"#, r"<\xff\xc8>"),
        (
            r#"cjson.decode('"open')"#,
            "error: Expected value but found unexpected end of string at character 6",
        ),
        (r#"cjson.decode('""')"#, "<>"),
        (
            r#"cjson.decode("'a'")"#,
            "error: Expected value but found invalid token at character 1",
        ),
    ]);
}

#[test]
fn json_reads_numbers() {
    check_values(&[
        (
            "cjson.decode('[0, -0, 1, -1, 10, 1.5, -1.5, 0.1, 1e3, 1E3, 1e+3, 1e-3, 1.25e2]')",
            "{0, -0, 1, -1, 10, 1.5, -1.5, 0.1, 1000, 1000, 1000, 0.001, 125}",
        ),
        (
            "cjson.decode('[9007199254740993, 18446744073709551616, 1e308, 1e-320, 0.30000000000000004]')",
            "{9007199254740992, 1.8446744073709552e+19, 1e+308, 9.9998886718268e-321, 0.30000000000000004}",
        ),
        ("cjson.decode('1e400')", "inf"),
        ("cjson.decode('-1e400')", "-inf"),
        ("cjson.decode('01')", "1"),
        ("cjson.decode('-01')", "-1"),
        ("cjson.decode('+1')", "1"),
        (
            "cjson.decode('.5')",
            "error: Expected value but found invalid token at character 1",
        ),
        ("cjson.decode('5.')", "5"),
        (
            "cjson.decode('-')",
            "error: Expected value but found invalid number at character 1",
        ),
        (
            "cjson.decode('1e')",
            "error: Expected the end but found invalid token at character 2",
        ),
        ("cjson.decode('0x10')", "16"),
        ("cjson.decode('inf')", "inf"),
        ("cjson.decode('nan')", "nan"),
        ("cjson.decode('-Infinity')", "-inf"),
        (
            "cjson.decode('1 2')",
            "error: Expected the end but found T_NUMBER at character 3",
        ),
        ("cjson.decode(12)", "12"),
    ]);
}

#[test]
fn json_reads_tables_and_words() {
    check_values(&[
        (r"cjson.decode(' \t\r\n[ 1 , 2 ] \n')", "{1, 2}"),
        ("cjson.decode('[]')", "{}"),
        ("cjson.decode('{}')", "{}"),
        ("cjson.decode('[null, true, false]')", "{null, true, false}"),
        ("cjson.decode('null') == cjson.null", "true"),
        (r#"cjson.decode('{"a": null}').a == nil"#, "false"),
        ("type(cjson.null)", "<userdata>"),
        (
            r#"cjson.decode('{"1": "a", "2": "b"}')"#,
            "{<1>=<a>, <2>=<b>}",
        ),
        (r#"cjson.decode('{"a": 1, "a": 2}')"#, "{<a>=2}"),
        (
            r#"cjson.decode('{"": {"b": [{}, [], {"c": [[1]]}]}}')"#,
            "{<>={<b>={{}, {}, {<c>={{1}}}}}}",
        ),
        ("#cjson.decode('[null, null, null]')", "3"),
        ("cjson.encode(cjson.decode('[]'))", "<{}>"),
        (
            "local t = cjson.decode(('['):rep(1000) .. (']'):rep(1000)) local n = 0 while t do t = t[1] n = n + 1 end return n",
            "1000",
        ),
        (
            "cjson.decode(('['):rep(1001) .. (']'):rep(1001))",
            "error: Found too many nested data structures (1001) at character 1001",
        ),
        (
            r#"cjson.decode(('{"a":'):rep(1001) .. '1' .. ('}'):rep(1001))"#,
            "error: Found too many nested data structures (1001) at character 5001",
        ),
    ]);
}

#[test]
fn json_refuses_broken_input() {
    check_values(&[
        (
            "cjson.decode()",
            r"error: bad argument #1 to \'decode\' (expected 1 argument)",
        ),
        (
            "cjson.decode(nil)",
            r"error: bad argument #1 to \'decode\' (string expected, got nil)",
        ),
        (
            "cjson.decode({})",
            r"error: bad argument #1 to \'decode\' (string expected, got table)",
        ),
        (
            "cjson.decode('[]', 1)",
            r"error: bad argument #1 to \'decode\' (expected 1 argument)",
        ),
        (
            "cjson.decode('')",
            "error: Expected value but found T_END at character 1",
        ),
        (
            "cjson.decode('  ')",
            "error: Expected value but found T_END at character 3",
        ),
        (
            "cjson.decode('[')",
            "error: Expected value but found T_END at character 2",
        ),
        (
            "cjson.decode('[1')",
            "error: Expected comma or array end but found T_END at character 3",
        ),
        (
            "cjson.decode('[1,')",
            "error: Expected value but found T_END at character 4",
        ),
        (
            "cjson.decode('[1,]')",
            "error: Expected value but found T_ARR_END at character 4",
        ),
        (
            "cjson.decode('[,1]')",
            "error: Expected value but found T_COMMA at character 2",
        ),
        (
            "cjson.decode('[1 2]')",
            "error: Expected comma or array end but found T_NUMBER at character 4",
        ),
        (
            "cjson.decode(']')",
            "error: Expected value but found T_ARR_END at character 1",
        ),
        (
            "cjson.decode('{')",
            "error: Expected object key string but found T_END at character 2",
        ),
        (
            r#"cjson.decode('{"a"')"#,
            "error: Expected colon but found T_END at character 5",
        ),
        (
            r#"cjson.decode('{"a":')"#,
            "error: Expected value but found T_END at character 6",
        ),
        (
            r#"cjson.decode('{"a":1')"#,
            "error: Expected comma or object end but found T_END at character 7",
        ),
        (
            r#"cjson.decode('{"a":1,')"#,
            "error: Expected object key string but found T_END at character 8",
        ),
        (
            r#"cjson.decode('{"a":1,}')"#,
            "error: Expected object key string but found T_OBJ_END at character 8",
        ),
        (
            r#"cjson.decode('{"a" 1}')"#,
            "error: Expected colon but found T_NUMBER at character 6",
        ),
        (
            "cjson.decode('{a:1}')",
            "error: Expected object key string but found invalid token at character 2",
        ),
        (
            "cjson.decode('{1:1}')",
            "error: Expected object key string but found T_NUMBER at character 2",
        ),
        (
            "cjson.decode('[1}')",
            "error: Expected comma or array end but found T_OBJ_END at character 3",
        ),
        (
            "cjson.decode('[] x')",
            "error: Expected the end but found invalid token at character 4",
        ),
        (
            "cjson.decode('True')",
            "error: Expected value but found invalid token at character 1",
        ),
        (
            "cjson.decode('nul')",
            "error: Expected value but found invalid token at character 1",
        ),
        (
            "cjson.decode('truex')",
            "error: Expected the end but found invalid token at character 5",
        ),
        (
            "cjson.decode('[1] // a')",
            "error: Expected the end but found invalid token at character 5",
        ),
        (
            r"cjson.decode('\239\187\191[]')",
            "error: Expected value but found invalid token at character 1",
        ),
    ]);
}

#[test]
fn msgpack_writes_values() {
    check_values(&[
        (
            "cmsgpack.pack(0, 1, 127, 128, 255, 256, 65535, 65536)",
            r"<\x00\x01\x7f\xcc\x80\xcc\xff\xcd\x01\x00\xcd\xff\xff\xce\x00\x01\x00\x00>",
        ),
        ("cmsgpack.pack(2^32 - 1)", r"<\xce\xff\xff\xff\xff>"),
        (
            "cmsgpack.pack(2^32)",
            r"<\xcf\x00\x00\x00\x01\x00\x00\x00\x00>",
        ),
        (
            "cmsgpack.pack(2^53)",
            r"<\xcf\x00 \x00\x00\x00\x00\x00\x00>",
        ),
        (
            "cmsgpack.pack(2^62)",
            r"<\xcf@\x00\x00\x00\x00\x00\x00\x00>",
        ),
        ("cmsgpack.pack(2^63)", r"<\xca_\x00\x00\x00>"),
        ("cmsgpack.pack(2^64)", r"<\xca_\x80\x00\x00>"),
        (
            "cmsgpack.pack(-1, -32, -33, -128, -129, -32768, -32769)",
            r"<\xff\xe0\xd0\xdf\xd0\x80\xd1\xff\x7f\xd1\x80\x00\xd2\xff\xff\x7f\xff>",
        ),
        ("cmsgpack.pack(-2^31)", r"<\xd2\x80\x00\x00\x00>"),
        (
            "cmsgpack.pack(-2^31 - 1)",
            r"<\xd3\xff\xff\xff\xff\x7f\xff\xff\xff>",
        ),
        (
            "cmsgpack.pack(-2^63)",
            r"<\xd3\x80\x00\x00\x00\x00\x00\x00\x00>",
        ),
        (
            "cmsgpack.pack(1.5, -0.5, 0.1, 1e300)",
            r"<\xca?\xc0\x00\x00\xca\xbf\x00\x00\x00\xcb?\xb9\x99\x99\x99\x99\x99\x9a\xcb~7\xe4<\x88\x00u\x9c>",
        ),
        (
            "cmsgpack.pack(1/0, -1/0)",
            r"<\xca\x7f\x80\x00\x00\xca\xff\x80\x00\x00>",
        ),
        ("cmsgpack.unpack(cmsgpack.pack(0/0))", "nan"),
        (
            "cmsgpack.unpack(cmsgpack.pack(0, 127, 128, 65535, 65536, 2^32 - 1, 2^32, 2^53, 2^62, 2^63, 2^64))",
            "0, 127, 128, 65535, 65536, 4294967295, 4294967296, 9007199254740992, 4.6116860184273879e+18, 9.2233720368547758e+18, 1.8446744073709552e+19",
        ),
        (
            "cmsgpack.unpack(cmsgpack.pack(-1, -32, -33, -128, -129, -32769, -2^31, -2^31 - 1, -2^53, -2^63, 0.1, 1e300))",
            "-1, -32, -33, -128, -129, -32769, -2147483648, -2147483649, -9007199254740992, -9.2233720368547758e+18, 0.1, 1e+300",
        ),
        (
            "cmsgpack.pack(nil, true, false, '', 'abc')",
            r"<\xc0\xc3\xc2\xa0\xa3abc>",
        ),
        ("cmsgpack.pack(('a'):rep(31)):sub(1, 4)", r"<\xbfaaa>"),
        ("cmsgpack.pack(('a'):rep(32)):sub(1, 4)", r"<\xd9 aa>"),
        ("cmsgpack.pack(('a'):rep(255)):sub(1, 4)", r"<\xd9\xffaa>"),
        (
            "cmsgpack.pack(('a'):rep(256)):sub(1, 4)",
            r"<\xda\x01\x00a>",
        ),
        (
            "cmsgpack.pack(('a'):rep(65535)):sub(1, 4)",
            r"<\xda\xff\xffa>",
        ),
        (
            "cmsgpack.pack(('a'):rep(65536)):sub(1, 6)",
            r"<\xdb\x00\x01\x00\x00a>",
        ),
        ("cmsgpack.pack({})", r"<\x90>"),
        ("cmsgpack.pack({a = 1})", r"<\x81\xa1a\x01>"),
        ("cmsgpack.pack({[2] = 'x'})", r"<\x81\x02\xa1x>"),
        (
            "cmsgpack.pack({[1.5] = 'x'})",
            r"<\x81\xca?\xc0\x00\x00\xa1x>",
        ),
        ("cmsgpack.pack({[true] = {}})", r"<\x81\xc3\x90>"),
        ("cmsgpack.pack({1, nil, 3})", r"<\x82\x01\x01\x03\x03>"),
        (
            "cmsgpack.pack({{{}}, {a = {1}}})",
            r"<\x92\x91\x90\x81\xa1a\x91\x01>",
        ),
        ("cmsgpack.pack(tostring)", r"<\xc0>"),
        ("cmsgpack.pack(cjson.null)", r"<\xc0>"),
        (
            "cmsgpack.pack()",
            r"error: bad argument #0 to \'pack\' (MessagePack pack needs input.)",
        ),
        ("local t = {} t[1] = t return #cmsgpack.pack(t)", "17"),
    ]);
}

#[test]
fn msgpack_carries_tables_of_every_size() {
    let server = start_server();
    let cases = [
        (
            "local r = {} for _, n in ipairs({5, 15, 16, 100}) do local t = {} for i = 1, n do t[i] = i end local p = cmsgpack.pack(t) local u = cmsgpack.unpack(p) local s = 0 for _, v in ipairs(u) do s = s + v end r[#r + 1] = {n, #p, p:sub(1, 5), #u, s} end return r",
            r"{{5, 6, <\x95\x01\x02\x03\x04>, 5, 15}, {15, 16, <\x9f\x01\x02\x03\x04>, 15, 120}, {16, 19, <\xdc\x00\x10\x01\x02>, 16, 136}, {100, 103, <\xdc\x00d\x01\x02>, 100, 5050}}",
        ),
        (
            "local r = {} for _, n in ipairs({65535}) do local t = {} for i = 1, n do t[i] = i end local p = cmsgpack.pack(t) local u = cmsgpack.unpack(p) local s = 0 for _, v in ipairs(u) do s = s + v end r[#r + 1] = {n, #p, p:sub(1, 5), #u, s} end return r",
            r"{{65535, 196226, <\xdc\xff\xff\x01\x02>, 65535, 2147450880}}",
        ),
        (
            "local r = {} for _, n in ipairs({65536}) do local t = {} for i = 1, n do t[i] = i end local p = cmsgpack.pack(t) local u = cmsgpack.unpack(p) local s = 0 for _, v in ipairs(u) do s = s + v end r[#r + 1] = {n, #p, p:sub(1, 5), #u, s} end return r",
            r"{{65536, 196233, <\xdd\x00\x01\x00\x00>, 65536, 2147516416}}",
        ),
        (
            "local r = {} for _, n in ipairs({5, 15, 16, 100}) do local t = {} for i = 1, n do t['k' .. i] = i end local p = cmsgpack.pack(t) local c, s = 0, 0 for k, v in pairs(cmsgpack.unpack(p)) do c = c + 1 s = s + (k == 'k' .. v and v or 0) end r[#r + 1] = {n, #p, p:byte(1), c, s} end return r",
            "{{5, 21, 133, 5, 15}, {15, 67, 143, 15, 120}, {16, 74, 222, 16, 136}, {100, 495, 222, 100, 5050}}",
        ),
        (
            "local r = {} for _, n in ipairs({65535}) do local t = {} for i = 1, n do t['k' .. i] = i end local p = cmsgpack.pack(t) local c, s = 0, 0 for k, v in pairs(cmsgpack.unpack(p)) do c = c + 1 s = s + (k == 'k' .. v and v or 0) end r[#r + 1] = {n, #p, p:byte(1), c, s} end return r",
            "{{65535, 643865, 222, 65535, 2147450880}}",
        ),
        (
            "local r = {} for _, n in ipairs({65536}) do local t = {} for i = 1, n do t['k' .. i] = i end local p = cmsgpack.pack(t) local c, s = 0, 0 for k, v in pairs(cmsgpack.unpack(p)) do c = c + 1 s = s + (k == 'k' .. v and v or 0) end r[#r + 1] = {n, #p, p:byte(1), c, s} end return r",
            "{{65536, 643879, 223, 65536, 2147516416}}",
        ),
        (
            "local r = {} for _, n in ipairs({0, 31, 32, 255, 256, 65535, 65536, 70000}) do local a = ('x'):rep(n) r[#r + 1] = {n, #cmsgpack.pack(a), cmsgpack.unpack(cmsgpack.pack(a)) == a} end return r",
            "{{0, 1, true}, {31, 32, true}, {32, 34, true}, {255, 257, true}, {256, 259, true}, {65535, 65538, true}, {65536, 65541, true}, {70000, 70005, true}}",
        ),
        (
            "local t = 1 for i = 1, 15 do t = {t} end return cmsgpack.pack(t)",
            r"<\x91\x91\x91\x91\x91\x91\x91\x91\x91\x91\x91\x91\x91\x91\x91\x01>",
        ),
        (
            "local t = 1 for i = 1, 20 do t = {t} end return cmsgpack.pack(t)",
            r"<\x91\x91\x91\x91\x91\x91\x91\x91\x91\x91\x91\x91\x91\x91\x91\x91\xc0>",
        ),
    ];
    check_on(&mut server.connect(""), &cases);
}

#[test]
fn msgpack_reads_every_type() {
    check_values(&[
        (r"cmsgpack.unpack('\0\127\224\255')", "0, 127, -32, -1"),
        (
            r"cmsgpack.unpack('\204\255\205\1\0\206\1\0\0\0\207\0\0\0\1\0\0\0\0')",
            "255, 256, 16777216, 4294967296",
        ),
        (
            r"cmsgpack.unpack('\207\255\255\255\255\255\255\255\255')",
            "-1",
        ),
        (
            r"cmsgpack.unpack('\208\128\209\128\0\210\128\0\0\0\211\128\0\0\0\0\0\0\0')",
            "-128, -32768, -2147483648, -9.2233720368547758e+18",
        ),
        (
            r"cmsgpack.unpack('\202\63\192\0\0\203\191\224\0\0\0\0\0\0')",
            "1.5, -0.5",
        ),
        (r"cmsgpack.unpack('\192\194\195')", "nil, false, true"),
        (
            r"cmsgpack.unpack('\160\161a\217\2bc\218\0\1d\219\0\0\0\1e')",
            "<>, <a>, <bc>, <d>, <e>",
        ),
        (
            r"cmsgpack.unpack('\196\1a')",
            "error: Bad data format in input.",
        ),
        (
            r"cmsgpack.unpack('\197\0\1a')",
            "error: Bad data format in input.",
        ),
        (
            r"cmsgpack.unpack('\193')",
            "error: Bad data format in input.",
        ),
        (
            r"cmsgpack.unpack('\212\1a')",
            "error: Bad data format in input.",
        ),
        (
            r"cmsgpack.unpack('\144\128\146\1\2\129\161a\1\220\0\1\5\221\0\0\0\1\6\222\0\1\1\2\223\0\0\0\1\3\4')",
            "{}, {}, {1, 2}, {<a>=1}, {5}, {6}, {2}, {3=4}",
        ),
        ("cmsgpack.unpack('')", ""),
        (
            r"cmsgpack.unpack('\205\1')",
            "error: Missing bytes in input.",
        ),
        (
            r"cmsgpack.unpack('\163ab')",
            "error: Missing bytes in input.",
        ),
        (
            r"cmsgpack.unpack('\146\1')",
            "error: Missing bytes in input.",
        ),
        (
            r"cmsgpack.unpack('\129\1')",
            "error: Missing bytes in input.",
        ),
        (
            r"cmsgpack.unpack('\221\255\255\255\255')",
            "error: Missing bytes in input.",
        ),
        (
            r"cmsgpack.unpack('\1\2\205')",
            "error: Missing bytes in input.",
        ),
        (
            r"cmsgpack.unpack('\129\192\1')",
            "error: table index is nil",
        ),
        (
            "cmsgpack.unpack({})",
            r"error: bad argument #1 to \'unpack\' (string expected, got table)",
        ),
        (
            "cmsgpack.unpack()",
            r"error: bad argument #1 to \'unpack\' (string expected, got no value)",
        ),
        (r"cmsgpack.unpack_one('\1\2\3')", "1, 1"),
        (r"cmsgpack.unpack_one('\1\2\3', 1)", "2, 2"),
        (r"cmsgpack.unpack_one('\1\2\3', 2)", "-1, 3"),
        (r"cmsgpack.unpack_one('\1\2\3', 3)", "-1"),
        (
            r"cmsgpack.unpack_one('\1\2\3', -1)",
            "error: Invalid request to unpack with offset of -1 and limit of 3.",
        ),
        (r"cmsgpack.unpack_limit('\1\2\3', 2)", "2, 1, 2"),
        (r"cmsgpack.unpack_limit('\1\2\3', 2, 2)", "-1, 3"),
        (r"cmsgpack.unpack_limit('\1\2\3', 0)", "1, 2, 3"),
        (
            r"cmsgpack.unpack_limit('\1\2\3', -1)",
            "error: Invalid request to unpack with offset of 0 and limit of 3.",
        ),
    ]);
}

#[test]
fn struct_packs_every_letter() {
    check_values(&[
        (
            "struct.pack('>bBhHiIlL', -1, 255, -2, 65535, -3, 7, -4, 8)",
            r"<\xff\xff\xff\xfe\xff\xff\xff\xff\xff\xfd\x00\x00\x00\x07\xff\xff\xff\xff\xff\xff\xff\xfc\x00\x00\x00\x00\x00\x00\x00\x08>",
        ),
        (
            "struct.pack('<bBhHiIlL', -1, 255, -2, 65535, -3, 7, -4, 8)",
            r"<\xff\xff\xfe\xff\xff\xff\xfd\xff\xff\xff\x07\x00\x00\x00\xfc\xff\xff\xff\xff\xff\xff\xff\x08\x00\x00\x00\x00\x00\x00\x00>",
        ),
        (
            "struct.pack('=I', 1)",
            r"error: bad argument #1 to \'pack\' (invalid format option \'=\')",
        ),
        (
            "struct.pack('>T', 258)",
            r"<\x00\x00\x00\x00\x00\x00\x01\x02>",
        ),
        (
            "struct.pack('<T', 258)",
            r"<\x02\x01\x00\x00\x00\x00\x00\x00>",
        ),
        (
            "struct.pack('>i1i2i3i4i8', -1, -2, -3, -4, -5)",
            r"<\xff\xff\xfe\xff\xff\xfd\xff\xff\xff\xfc\xff\xff\xff\xff\xff\xff\xff\xfb>",
        ),
        (
            "struct.pack('<I1I2I3I4I8', 1, 2, 3, 4, 5)",
            r"<\x01\x02\x00\x03\x00\x00\x04\x00\x00\x00\x05\x00\x00\x00\x00\x00\x00\x00>",
        ),
        ("struct.pack('>f', 1.5)", r"<?\xc0\x00\x00>"),
        ("struct.pack('<f', 1.5)", r"<\x00\x00\xc0?>"),
        (
            "struct.pack('>d', -0.1)",
            r"<\xbf\xb9\x99\x99\x99\x99\x99\x9a>",
        ),
        (
            "struct.pack('<d', -0.1)",
            r"<\x9a\x99\x99\x99\x99\x99\xb9\xbf>",
        ),
        ("struct.pack('>bxxb', 1, 2)", r"<\x01\x00\x00\x02>"),
        ("struct.pack('s', 'abc')", r"<abc\x00>"),
        ("struct.pack('s', '')", r"<\x00>"),
        ("struct.pack('c0', 'abc')", "<abc>"),
        ("struct.pack('c2', 'abc')", "<ab>"),
        ("struct.pack('c', 'abc')", "<a>"),
        ("struct.pack('c3', 'abc')", "<abc>"),
        ("struct.pack('Bc0', 3, 'abc')", r"<\x03abc>"),
        (
            "struct.pack('>!4bi4', 1, 2)",
            r"<\x01\x00\x00\x00\x00\x00\x00\x02>",
        ),
        (
            "struct.pack('>!bd', 1, 2)",
            r"<\x01\x00\x00\x00\x00\x00\x00\x00@\x00\x00\x00\x00\x00\x00\x00>",
        ),
        ("struct.pack('>!2bi4', 1, 2)", r"<\x01\x00\x00\x00\x00\x02>"),
        ("struct.pack('b b', 1, 2)", r"<\x01\x02>"),
        ("struct.pack('B', 256)", r"<\x00>"),
        ("struct.pack('>h', 1.9)", r"<\x00\x01>"),
        ("struct.pack('>H', '12')", r"<\x00\x0c>"),
        ("struct.pack('')", "<>"),
    ]);
}

#[test]
fn struct_unpacks_every_letter() {
    check_values(&[
        (
            "struct.unpack('>bBhHiIlL', struct.pack('>bBhHiIlL', -1, 255, -2, 65535, -3, 4294967295, -4, 8))",
            "-1, 255, -2, 65535, -3, 4294967295, -4, 8, 31",
        ),
        (
            "struct.unpack('<bBhHiIlL', struct.pack('<bBhHiIlL', -1, 255, -2, 65535, -3, 4294967295, -4, 8))",
            "-1, 255, -2, 65535, -3, 4294967295, -4, 8, 31",
        ),
        (
            r"struct.unpack('>i3I3', '\255\255\254\255\255\254')",
            "-2, 16777214, 7",
        ),
        (
            r"struct.unpack('>I8', '\255\255\255\255\255\255\255\255')",
            "1.8446744073709552e+19, 9",
        ),
        (r"struct.unpack('<f', '\0\0\192\63')", "1.5, 5"),
        (
            r"struct.unpack('>d', '\63\185\153\153\153\153\153\154')",
            "0.1, 9",
        ),
        (r"struct.unpack('sB', 'abc\0\7')", "<abc>, 7, 6"),
        (r"struct.unpack('Bc0', '\3abcdef')", "<abc>, 5"),
        (r"struct.unpack('>I2c0c1', '\0\2abc')", "<ab>, <c>, 6"),
        ("struct.unpack('c3', 'abcdef')", "<abc>, 4"),
        ("struct.unpack('c', 'abc')", "<a>, 2"),
        (r"struct.unpack('bxb', '\1\2\3')", "1, 3, 4"),
        (r"struct.unpack('b', '\1\2\3', 2)", "2, 3"),
        (r"struct.unpack('b', '\1\2\3', 3)", "3, 4"),
        (
            r"struct.unpack('b', '\1\2\3', 4)",
            r"error: bad argument #2 to \'unpack\' (data string too short)",
        ),
        (
            r"struct.unpack('b', '\1\2\3', 0)",
            r"error: bad argument #3 to \'unpack\' (offset must be 1 or greater)",
        ),
        (
            r"struct.unpack('b', '\1\2\3', -1)",
            r"error: bad argument #2 to \'unpack\' (data string too short)",
        ),
        (r"struct.unpack('!4bi4', '\1\0\0\0\2\0\0\0')", "1, 2, 9"),
        ("struct.unpack('', 'abc')", "1"),
        (
            "struct.size('b') + struct.size('h') * 10 + struct.size('i') * 100 + struct.size('l') * 1000 + struct.size('T') * 10000",
            "88421",
        ),
        (
            "struct.size('f') + struct.size('d') * 10 + struct.size('x') * 100 + struct.size('c5') * 1000 + struct.size('i7') * 10000",
            "75184",
        ),
        ("struct.size('!bi')", "8"),
        ("struct.size('!4bd')", "12"),
        ("struct.size('bi')", "5"),
        ("struct.size('')", "0"),
    ]);
}

#[test]
fn struct_errors() {
    check_values(&[
        (
            "struct.size('s')",
            r"error: bad argument #1 to \'size\' (option \'s\' has no fixed size)",
        ),
        (
            "struct.size('c0')",
            r"error: bad argument #1 to \'size\' (option \'c0\' has no fixed size)",
        ),
        ("struct.size('z')", "0"),
        (
            "struct.pack('z', 1)",
            r"error: bad argument #1 to \'pack\' (invalid format option \'z\')",
        ),
        (
            "struct.pack('b')",
            r"error: bad argument #2 to \'pack\' (number expected, got nil)",
        ),
        (
            "struct.pack('b', 'x')",
            r"error: bad argument #2 to \'pack\' (number expected, got string)",
        ),
        (
            "struct.pack('s', {})",
            r"error: bad argument #2 to \'pack\' (string expected, got table)",
        ),
        (
            "struct.pack('i33', 1)",
            "error: integral size 33 is larger than limit of 32",
        ),
        ("struct.pack('i0', 1)", "<>"),
        (
            "struct.pack('!3b', 1)",
            "error: alignment 3 is not a power of 2",
        ),
        ("struct.pack('!32b', 1)", r"<\x01>"),
        (
            "struct.pack('c4', 'abc')",
            r"error: bad argument #3 to \'pack\' (string too short)",
        ),
        (
            "struct.pack('i99999999999', 1)",
            "error: integral size overflow",
        ),
        (
            "struct.pack()",
            r"error: bad argument #1 to \'pack\' (string expected, got no value)",
        ),
        (
            "struct.unpack('i', 'abc')",
            r"error: bad argument #2 to \'unpack\' (data string too short)",
        ),
        (
            "struct.unpack('s', 'abc')",
            "error: unfinished string in data",
        ),
        (
            "struct.unpack('c0', 'abc')",
            r"error: format \'c0\' needs a previous size",
        ),
        (
            r"struct.unpack('Bc0', '\5abc')",
            r"error: bad argument #2 to \'unpack\' (data string too short)",
        ),
        (
            r"struct.unpack('sc0', 'a\0b')",
            r"error: format \'c0\' needs a previous size",
        ),
        (
            "struct.unpack('c2147483647', 'abc')",
            r"error: bad argument #2 to \'unpack\' (data string too short)",
        ),
        (
            "struct.unpack('b')",
            r"error: bad argument #2 to \'unpack\' (string expected, got no value)",
        ),
        (
            "struct.unpack('?', 'a')",
            r"error: bad argument #1 to \'unpack\' (invalid format option \'?\')",
        ),
    ]);
}

#[test]
fn bits() {
    check_values(&[
        (
            "bit.tobit(0), bit.tobit(-1), bit.tobit(2^31), bit.tobit(2^32), bit.tobit(2^32 + 5), bit.tobit(-2^31 - 1), bit.tobit(0xffffffff)",
            "0, -1, -2147483648, 0, 5, 2147483647, -1",
        ),
        (
            "bit.tobit(1.4), bit.tobit(1.5), bit.tobit(2.5), bit.tobit(-1.5), bit.tobit('12'), bit.tobit('0x10')",
            "1, 2, 2, -2, 12, 16",
        ),
        ("bit.tobit(2^40 + 3), bit.tobit(-2^40 - 3)", "3, -3"),
        (
            "bit.bnot(0), bit.bnot(-1), bit.bnot(1), bit.bnot(0x7fffffff), bit.bnot(0x80000000)",
            "-1, 0, -2, -2147483648, 2147483647",
        ),
        (
            "bit.band(0xff, 0x0f), bit.band(-1, 0x12345678), bit.band(7, 6, 4), bit.band(5), bit.band(2^32 + 1, 3)",
            "15, 305419896, 4, 5, 1",
        ),
        (
            "bit.bor(1, 2, 4, 8), bit.bor(-2, 1), bit.bor(0x80000000, 1), bit.bor(5)",
            "15, -1, -2147483647, 5",
        ),
        (
            "bit.bxor(5, 3), bit.bxor(-1, 5), bit.bxor(1, 2, 3), bit.bxor(0xffffffff, 0xffffffff)",
            "6, -6, 0, 0",
        ),
        (
            "bit.lshift(1, 0), bit.lshift(1, 31), bit.lshift(1, 32), bit.lshift(1, 33), bit.lshift(-1, 4), bit.lshift(1, -1)",
            "1, -2147483648, 1, 2, -16, -2147483648",
        ),
        (
            "bit.rshift(-1, 0), bit.rshift(-1, 1), bit.rshift(-1, 31), bit.rshift(256, 40), bit.rshift(1, -1)",
            "-1, 2147483647, 1, 1, 0",
        ),
        (
            "bit.arshift(-256, 4), bit.arshift(-1, 31), bit.arshift(256, 4), bit.arshift(0x80000000, 32), bit.arshift(-8, 33)",
            "-16, -1, 16, -2147483648, -4",
        ),
        (
            "bit.rol(0x12345678, 12), bit.rol(1, 31), bit.rol(1, 32), bit.rol(-2, 1), bit.rol(1, -1)",
            "1164411171, -2147483648, 1, -3, -2147483648",
        ),
        (
            "bit.ror(0x12345678, 12), bit.ror(1, 1), bit.ror(1, 32), bit.ror(-2, 1), bit.ror(1, -1)",
            "1736516421, -2147483648, 1, 2147483647, 2",
        ),
        (
            "bit.bswap(0x12345678), bit.bswap(0x78563412), bit.bswap(255), bit.bswap(-1), bit.bswap(1)",
            "2018915346, 305419896, -16777216, -1, 16777216",
        ),
        (
            "bit.tohex(1), bit.tohex(-1), bit.tohex(2^32), bit.tohex(0xabcdef)",
            "<00000001>, <ffffffff>, <00000000>, <00abcdef>",
        ),
        (
            "bit.tohex(0xabcdef, 4), bit.tohex(0xabcdef, -4), bit.tohex(0xabcdef, 1), bit.tohex(0xabcdef, 0), bit.tohex(0xabcdef, 20), bit.tohex(0xabcdef, -8)",
            "<cdef>, <CDEF>, <f>, <>, <00abcdef>, <00ABCDEF>",
        ),
        (
            "bit.tobit()",
            r"error: bad argument #1 to \'tobit\' (number expected, got no value)",
        ),
        (
            "bit.tobit('x')",
            r"error: bad argument #1 to \'tobit\' (number expected, got string)",
        ),
        (
            "bit.tobit({})",
            r"error: bad argument #1 to \'tobit\' (number expected, got table)",
        ),
        (
            "bit.band()",
            r"error: bad argument #1 to \'band\' (number expected, got no value)",
        ),
        (
            "bit.band(1, nil)",
            r"error: bad argument #2 to \'band\' (number expected, got nil)",
        ),
        (
            "bit.lshift(1)",
            r"error: bad argument #2 to \'lshift\' (number expected, got no value)",
        ),
        (
            "bit.tohex(1, 'x')",
            r"error: bad argument #2 to \'tohex\' (number expected, got string)",
        ),
    ]);
}
