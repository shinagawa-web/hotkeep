use support::{Connection, on_connection, request};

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

fn check_values(cases: &[(&str, &str)]) {
    on_connection(|connection| {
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
    });
}

#[test]
fn classes() {
    check_values(&[
        (
            "local r = {} for c in ('acdlpsuwxzACDLPSUWXZ'):gmatch('.') do local n = {} for i = 0, 255 do if string.char(i):find('^%' .. c .. '$') then n[#n + 1] = i end end local s, a = 0, {} for j, v in ipairs(n) do if n[j - 1] ~= v - 1 then a[#a + 1] = v end if n[j + 1] ~= v + 1 then a[#a + 1] = v end end r[#r + 1] = c .. #n .. ':' .. table.concat(a, ',') end return r",
            "{<a52:65,90,97,122>, <c33:0,31,127,127>, <d10:48,57>, <l26:97,122>, <p32:33,47,58,64,91,96,123,126>, <s6:9,13,32,32>, <u26:65,90>, <w62:48,57,65,90,97,122>, <x22:48,57,65,70,97,102>, <z1:0,0>, <A204:0,64,91,96,123,255>, <C223:32,126,128,255>, <D246:0,47,58,255>, <L230:0,96,123,255>, <P224:0,32,48,57,65,90,97,122,127,255>, <S250:0,8,14,31,33,255>, <U230:0,64,91,255>, <W194:0,47,58,64,91,96,123,255>, <X234:0,47,58,64,71,96,103,255>, <Z255:1,255>}",
        ),
        ("('a.b%c'):find('%.'), ('a.b%c'):find('%%')", "2, 4, 4"),
        (r"('a\nb'):match('a.b')", r"<a\nb>"),
        (r"('a\0b'):find('%z')", "2, 2"),
        (r"('a\0b'):match('a.b')", r"<a\x00b>"),
        (r"('h\195\169'):gsub('%a', '_')", r"<_\xc3\xa9>, 1"),
        ("('x y'):match('%S+$')", "<y>"),
    ]);
}

#[test]
fn sets_and_ranges() {
    check_values(&[
        ("('hello'):match('[aeiou]')", "<e>"),
        ("('hello'):match('[^aeiou]+', 3)", "<ll>"),
        ("('k3-z9'):gsub('[a-z0-8]', '.')", "<..-.9>, 3"),
        ("('a-b'):match('[a-]+')", "<a->"),
        ("('a-b'):match('[-b]+')", "<-b>"),
        ("('a]b'):match('[]]')", "<]>"),
        ("('a]b'):match('[^]]+')", "<a>"),
        ("('a^b'):find('[b^]')", "2, 2"),
        ("('a.b*c'):gsub('[.*]', '_')", "<a_b_c>, 2"),
        ("('foo_bar 12'):match('[%w_]+')", "<foo_bar>"),
        ("('foo_bar 12'):match('[^%w_]')", "< >"),
        ("('a%b'):find('[%%]')", "2, 2"),
        (r"('\200\201'):find('[\200-\210]+')", "1, 2"),
        ("('b'):find('[c-a]')", "nil"),
        ("('a-z'):gsub('[%a-z]', '.')", "<...>, 3"),
        ("('x]'):find('[x%]]+')", "1, 2"),
        ("('ab'):find('[^%s%d]*')", "1, 2"),
    ]);
}

#[test]
fn repeats() {
    check_values(&[
        (
            "('aaa'):match('a*'), ('aaa'):match('a+'), ('aaa'):match('a-'), ('aaa'):match('a?')",
            "<aaa>, <aaa>, <>, <a>",
        ),
        (
            "('bbb'):match('a*'), ('bbb'):match('a+'), ('bbb'):match('a-'), ('bbb'):match('a?')",
            "<>, nil, <>, <>",
        ),
        (
            "('<a><b>'):match('<.*>'), ('<a><b>'):match('<.->')",
            "<<a><b>>, <<a>>",
        ),
        (
            "('aaab'):match('^a-b'), ('aaab'):match('a-$')",
            "<aaab>, <>",
        ),
        ("('color colour'):gsub('colou?r', 'x')", "<x x>, 2"),
        ("('a**b'):match('%*+')", "<**>"),
        ("('xay'):find('b*')", "1, 0"),
        ("('abc'):gsub('b*', '-')", "<-a--c->, 4"),
        ("('abc'):gsub('', '-')", "<-a-b-c->, 4"),
        ("('a+b'):find('+')", "2, 2"),
        ("('*a'):find('*a')", "1, 2"),
        ("('aaaa'):match('a?a?a?a?a')", "<aaaa>"),
        ("('ab12'):match('%a*%d-$')", "<ab12>"),
        ("('(a)*'):match('(a)*')", "nil"),
    ]);
}

#[test]
fn anchors() {
    check_values(&[
        (
            "('hello'):find('^h'), ('hello'):find('^e'), ('hello'):find('o$'), ('hello'):find('l$')",
            "1, nil, 5, nil",
        ),
        (
            "('hello'):match('^hello$'), ('hello!'):match('^hello$')",
            "<hello>, nil",
        ),
        ("('a^b$c'):find('b$c'), ('a^b'):find('a^b')", "3, 1, 3"),
        (
            "(''):find('^$'), (''):find(''), ('a'):find('^$')",
            "1, 1, nil",
        ),
        (
            "('hello'):match('^l+', 3), ('hello'):match('^e', 3)",
            "<ll>, nil",
        ),
        ("('aaa'):gsub('^a', 'b')", "<baa>, 1"),
        ("('a$'):match('a%$$')", "<a$>"),
        ("('^a'):match('^^a')", "<^a>"),
        ("('abc'):gsub('$', '!')", "<abc!>, 1"),
    ]);
}

#[test]
fn captures() {
    check_values(&[
        (
            "('key = value'):match('(%w+)%s*=%s*(%w+)')",
            "<key>, <value>",
        ),
        (
            "('key = value'):find('(%w+)%s*=%s*(%w+)')",
            "1, 11, <key>, <value>",
        ),
        (
            "('2026-12-29'):match('(%d+)-(%d+)-(%d+)')",
            "<2026>, <12>, <29>",
        ),
        ("('abc'):match('((a)(b(c)))')", "<abc>, <a>, <bc>, <c>"),
        ("('hello'):match('()ll()')", "3, 5"),
        ("('hello'):find('()ll()')", "3, 4, 3, 5"),
        ("('abc'):match('(x*)abc')", "<>"),
        ("('abc'):match('()')", "1"),
        ("('abc'):gsub('()', '%1')", "<1a2b3c4>, 4"),
        ("('abc'):match('(a)(x?)(b)')", "<a>, <>, <b>"),
        (
            "('abcdefghijklmnopqrstuvwxyzabcdef'):match(('(.)'):rep(32))",
            "<a>, <b>, <c>, <d>, <e>, <f>, <g>, <h>, <i>, <j>, <k>, <l>, <m>, <n>, <o>, <p>, <q>, <r>, <s>, <t>, <u>, <v>, <w>, <x>, <y>, <z>, <a>, <b>, <c>, <d>, <e>, <f>",
        ),
        ("('a'):match(('(.?)'):rep(33))", "error: too many captures"),
    ]);
}

#[test]
fn balance_and_back_references() {
    check_values(&[
        ("('f(a(b)c)d)'):match('%b()')", "<(a(b)c)>"),
        ("('f(a(b)c'):match('%b()')", "<(b)>"),
        ("('((('):match('%b()')", "nil"),
        (r#"('"a" b'):match('%b""')"#, r#"<\"a\">"#),
        ("('x[[y]]z'):gsub('%b[]', '')", "<xz>, 1"),
        (
            r#"('say "it\'s" ok'):match('(["\'])(.-)%1')"#,
            r#"<\">, <it\'s>"#,
        ),
        ("('abab abc'):match('(%a%a)%1')", "<ab>"),
        ("('hello book'):gsub('(%a)%1', '<%1>')", "<he<l>o b<o>k>, 2"),
        ("('aXbXa'):match('(a)(X)b%2%1')", "<a>, <X>"),
        ("('THE (quick) fox'):find('%((%a+)%)')", "5, 11, <quick>"),
        ("('THE (quick) fox'):gsub('%f[%a]%a+', 'w')", "<w (w) w>, 3"),
        ("('THE (quick) fox'):find('%f[%z]')", "16, 15"),
    ]);
}

#[test]
fn find_plain_and_start_places() {
    check_values(&[
        (
            "('a.b.c'):find('.', 1, true), ('a.b.c'):find('.', 3, true)",
            "2, 4, 4",
        ),
        ("('a.b'):find('%.', 1, true)", "nil"),
        (
            "('a.b'):find('', 1, true), ('a.b'):find('', 4, true), ('a.b'):find('', 10, true)",
            "1, 4, 4, 3",
        ),
        (
            "('hello'):find('l', 4), ('hello'):find('l', -2), ('hello'):find('l', -1), ('hello'):find('h', -100)",
            "4, 4, nil, 1, 1",
        ),
        (
            "('hello'):find('', 5), ('hello'):find('', 6), ('hello'):find('', 7)",
            "5, 6, 6, 5",
        ),
        (
            "('hello'):match('.', -1), ('hello'):match('.', 0), ('hello'):match('.', 9)",
            "<o>, <h>, nil",
        ),
        (r"('a\0b\0c'):find('\0c', 1, true)", "4, 5"),
        (
            "('a+b'):find('a+b'), ('a+b'):find('a+b', 1, true)",
            "nil, 1, 3",
        ),
        ("('hello'):find('l', '3')", "3, 3"),
        ("('a1b'):find(1)", "2, 2"),
        ("('hello'):find('l', nil, true)", "3, 3"),
        (
            "(('a'):rep(20000) .. 'b'):find('b', 1, true)",
            "20001, 20001",
        ),
    ]);
}

#[test]
fn all_matches() {
    check_values(&[
        (
            "local r = {} for w in ('one two  three'):gmatch('%a+') do r[#r + 1] = w end return r",
            "{<one>, <two>, <three>}",
        ),
        (
            "local r = {} for k, v in ('a=1, b=2'):gmatch('(%w+)=(%w+)') do r[k] = v end return r",
            "{<a>=<1>, <b>=<2>}",
        ),
        (
            "local r = {} for p in ('abc'):gmatch('()') do r[#r + 1] = p end return r",
            "{1, 2, 3, 4}",
        ),
        (
            "local r = {} for w in ('a,,b,'):gmatch('([^,]*)') do r[#r + 1] = w end return r",
            "{<a>, <>, <>, <b>, <>, <>}",
        ),
        (
            "local r = {} for w in ('hello'):gmatch('^h') do r[#r + 1] = w end return r",
            "{}",
        ),
        (
            "local r = {} for w in ('^h^h'):gmatch('^h') do r[#r + 1] = w end return r",
            "{<^h>, <^h>}",
        ),
        (
            "local r = {} for w in (''):gmatch('.*') do r[#r + 1] = w end return r",
            "{<>}",
        ),
        (
            "local r = {} for w in ('abc'):gmatch('x*') do r[#r + 1] = w end return r",
            "{<>, <>, <>, <>}",
        ),
        (
            "local n = 0 for w in ('ab '):rep(5000):gmatch('%a+') do n = n + #w end return n",
            "10000",
        ),
        (
            "('a'):gmatch()",
            r"error: bad argument #1 to \'gmatch\' (string expected, got no value)",
        ),
        ("type(('a'):gmatch('a'))", "<function>"),
    ]);
}

#[test]
fn replacement_by_text() {
    check_values(&[
        ("('hello world'):gsub('o', '0')", "<hell0 w0rld>, 2"),
        ("('hello world'):gsub('o', '0', 1)", "<hell0 world>, 1"),
        ("('hello world'):gsub('o', '0', 0)", "<hello world>, 0"),
        ("('hello world'):gsub('o', '0', -1)", "<hello world>, 0"),
        (
            "('hello world'):gsub('(%w+) (%w+)', '%2 %1')",
            "<world hello>, 1",
        ),
        ("('hello'):gsub('l', '%0%0')", "<hellllo>, 2"),
        ("('hello'):gsub('l', '%1')", "<hello>, 2"),
        ("('hello'):gsub('l', '%%')", "<he%%o>, 2"),
        (
            "('hello'):gsub('(l)', '%2')",
            "error: invalid capture index",
        ),
        ("('hello'):gsub('l', '%x')", "<hexxo>, 2"),
        ("('hello'):gsub('l', '%')", r"<he\x00\x00o>, 2"),
        ("('hello'):gsub('l', 5)", "<he55o>, 2"),
        (r"('a\0b'):gsub('%z', '\0\0')", r"<a\x00\x00b>, 1"),
        ("('abc'):gsub('%w', '%0%0', 2)", "<aabbc>, 2"),
        (
            "('hello'):gsub('l')",
            r"error: bad argument #2 to \'gsub\' (string/function/table expected)",
        ),
        (
            "('hello'):gsub('l', nil)",
            r"error: bad argument #2 to \'gsub\' (string/function/table expected)",
        ),
        (
            "('hello'):gsub('l', true)",
            r"error: bad argument #2 to \'gsub\' (string/function/table expected)",
        ),
        (
            "('x'):rep(3000):gsub('x', 'yz')",
            "6000 bytes fc777611699d1493e487257f221cfc36d3d90f6a, 3000",
        ),
    ]);
}

#[test]
fn replacement_by_tables_and_functions() {
    check_values(&[
        (
            "('$a $b $c'):gsub('%$(%w)', {a = 'one', b = 2, c = false})",
            "<one 2 $c>, 3",
        ),
        (
            "('a b'):gsub('%w', {a = true})",
            "error: invalid replacement value (a boolean)",
        ),
        (
            "('a b'):gsub('%w', {a = {}})",
            "error: invalid replacement value (a table)",
        ),
        ("('a b'):gsub('%w', {})", "<a b>, 2"),
        ("('abc'):gsub('()', {'x', 'y'})", "<xaybc>, 4"),
        ("('abc'):gsub('%w', string.upper)", "<ABC>, 3"),
        (
            "('abc'):gsub('%w', function(c) if c == 'b' then return nil end return c .. c end)",
            "<aabcc>, 3",
        ),
        (
            "('abc'):gsub('%w', function(c) if c == 'b' then return false end return 1.5 end)",
            "<1.5b1.5>, 3",
        ),
        (
            "('a=1 b=2'):gsub('(%w)=(%w)', function(k, v) return v .. '=' .. k end)",
            "<1=a 2=b>, 2",
        ),
        (
            "('abc'):gsub('(b)()', function(c, p) return c .. p end)",
            "<ab3c>, 1",
        ),
        (
            "('abc'):gsub('%w', function() return {} end)",
            "error: invalid replacement value (a table)",
        ),
        (
            "('abc'):gsub('%w', function() error('stopped here') end)",
            "error: stopped here",
        ),
        (
            "('abc'):gsub('%w', function(c) return (c:gsub('b', '[%0]')) end)",
            "<a[b]c>, 3",
        ),
        (
            "('a b'):gsub('%w', setmetatable({}, {__index = function(_, k) return k .. '!' end}))",
            "<a! b!>, 2",
        ),
    ]);
}

#[test]
fn broken_patterns() {
    check_values(&[
        (
            "('a'):find('[a')",
            r"error: malformed pattern (missing \']\')",
        ),
        (
            "('a'):find('[')",
            r"error: malformed pattern (missing \']\')",
        ),
        (
            "('a'):find('[]')",
            r"error: malformed pattern (missing \']\')",
        ),
        (
            "('a'):find('[^]')",
            r"error: malformed pattern (missing \']\')",
        ),
        (
            "('a'):find('[a%')",
            r"error: malformed pattern (missing \']\')",
        ),
        (
            "('a'):find('%')",
            r"error: malformed pattern (ends with \'%\')",
        ),
        (
            "('a'):find('a%')",
            r"error: malformed pattern (ends with \'%\')",
        ),
        ("('a'):find('(a')", "error: unfinished capture"),
        ("('a'):find('a)')", "nil"),
        ("('a'):find('(')", "error: unfinished capture"),
        ("('a'):find(')')", "nil"),
        ("('a'):find('%1')", "error: invalid capture index"),
        ("('a'):find('(a%1)')", "error: invalid capture index"),
        ("('aa'):find('(a)%2')", "error: invalid capture index"),
        ("('a'):find('%b')", "error: unbalanced pattern"),
        ("('a'):find('%b(')", "error: unbalanced pattern"),
        (
            "('a'):find('%f')",
            r"error: missing \'[\' after \'%f\' in pattern",
        ),
        (
            "('a'):find('%fa')",
            r"error: missing \'[\' after \'%f\' in pattern",
        ),
        ("('b'):find('a[')", "nil"),
        (
            "('a'):find()",
            r"error: bad argument #1 to \'find\' (string expected, got no value)",
        ),
        (
            "('a'):find({})",
            r"error: bad argument #1 to \'find\' (string expected, got table)",
        ),
        ("('a'):gsub('(', 'x')", "<xax>, 2"),
        ("('a'):match('(()')", "error: unfinished capture"),
        (
            "string.match()",
            r"error: bad argument #1 to \'match\' (string expected, got no value)",
        ),
        ("string.rep('x', 3, 'y')", "<xxx>"),
    ]);
}

#[test]
fn long_texts() {
    check_values(&[
        (
            "local s = (' '):rep(100) .. ('a b'):rep(6666) .. 'c' .. (' '):rep(100) local r = s:match('^%s*(.-)%s*$') return #s, #r, r",
            "20199, 19999, 19999 bytes d3e11104036a276d43b0a7393661bd930bc40041",
        ),
        (
            "local s = ('a'):rep(20000) return s:match('^%s*(.-)%s*$') == s",
            "true",
        ),
        ("(' '):rep(20000):match('^%s*(.-)%s*$')", "<>"),
        ("('a'):rep(20000):match('.-b')", "nil"),
        ("('a'):rep(20000):find('a*$')", "1, 20000"),
        ("('a'):rep(20000):gsub('a', '')", "<>, 20000"),
        (
            "('('):rep(1000) .. (')'):rep(1000) == (('('):rep(1000) .. (')'):rep(1000)):match('%b()')",
            "true",
        ),
        (
            "('a'):rep(190):match(('a?'):rep(190))",
            "<aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa>",
        ),
        (
            "('ab'):rep(10000):gsub('(a)(b)', '%2%1')",
            "20000 bytes 29ae3725c9064bd862820c2fdc5fd25b29db83e7, 10000",
        ),
    ]);
}
