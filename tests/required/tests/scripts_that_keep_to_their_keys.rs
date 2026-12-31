use support::{Connection, OK, exchange, get, on_connection, request, run};

const LIBRARY: &str = "#!lua name=kept\n\
    local function add(key, count) return redis.call('INCRBY', key, count) end\n\
    local seen\n\
    redis.register_function('kept_add', function(keys, args) return add(keys[1], args[1]) end)\n\
    redis.register_function{function_name='kept_all', callback=function(keys, args)\n\
    for _, key in ipairs(keys) do redis.call('INCR', key) end return #keys end}\n\
    redis.register_function({function_name='kept_other', callback=function(keys, args)\n\
    local before = seen seen = keys[1] return redis.call('INCR', before or keys[1]) end})\n\
    redis.register_function('kept_table', function(keys, args)\n\
    local function first() return redis.call('GET', keys[1]) end return first() end)";

fn call(connection: &mut Connection, words: &[&str], reply: &str) {
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    exchange(connection, &request(&words), reply.as_bytes());
}

fn check_scripts(name: &str, scripts: &[(&str, &str)]) {
    let [first, second, third] = [1, 2, 3].map(|number| format!("{name}:{number}"));
    let fill = format!("MSET {first} 1 {second} 2 {third} 3");
    on_connection(|connection| {
        for (script, reply) in scripts {
            for _ in 0..2 {
                run(connection, &fill, OK);
                let words = ["EVAL", script, "2", &first, &second, &third];
                call(connection, &words, reply);
            }
        }
    });
}

#[test]
fn scripts_name_their_keys_in_many_styles() {
    let scripts = [
        ("local k = KEYS[1] return redis.call(\"INCR\", k)", ":2\r\n"),
        (
            "local a, b = KEYS[1], KEYS[2] local c = b return redis.call('INCR', c)",
            ":3\r\n",
        ),
        (
            "local a, b = unpack(KEYS) return redis.call('GET', b)",
            "$1\r\n2\r\n",
        ),
        (
            "for i = 1, #KEYS do redis.call('INCR', KEYS[i]) end return 1",
            ":1\r\n",
        ),
        (
            "for _, key in ipairs(KEYS) do redis.call('INCR', key) end return 1;",
            ":1\r\n",
        ),
        (
            "return redis.call('MGET', unpack(KEYS))",
            "*2\r\n$1\r\n1\r\n$1\r\n2\r\n",
        ),
        (
            "local unpack = table.unpack or unpack return redis.call('DEL', unpack(KEYS))",
            ":2\r\n",
        ),
        (
            "local u = unpack return redis.call('DEL', (u(KEYS)))",
            ":1\r\n",
        ),
        (
            "local function add(key) return redis.call('INCR', key) end add(KEYS[1]) return add(KEYS[2])",
            ":3\r\n",
        ),
        (
            "local add = function(key, ...) return redis.call('INCR', key) end return add(KEYS[1], 5)",
            ":2\r\n",
        ),
        (
            "local function all(keys) return redis.call('EXISTS', unpack(keys, 1, 2)) end return all(KEYS)",
            ":2\r\n",
        ),
        (
            "local k if #ARGV > 5 then k = KEYS[1] elseif ARGV[2] then k = nil else k = KEYS[2] end return redis.call('GET', k)",
            "$1\r\n2\r\n",
        ),
        (
            "local k = #ARGV > 5 and KEYS[1] or KEYS[2] return redis.call('GET', k)",
            "$1\r\n2\r\n",
        ),
        (
            "local n = 0 repeat local k = KEYS[1] n = n + 1 until redis.call('INCR', k) > 3 return n",
            ":3\r\n",
        ),
        (
            "local n = 0x1 while n < 1e+1 do n = n + .5 if n > 3 then break end end do local k = KEYS[1] redis.call('INCR', k) end return 1",
            ":1\r\n",
        ),
        (
            "--[[ redis.call('GET', 'x') ]] -- KEYS\nlocal t = {[1] = 'a\\'b', c = [=[ ]] ]=]; 5} return redis.call('ECHO', t.c)",
            "$4\r\n ]] \r\n",
        ),
        (
            "local t = {} t.a, t[2] = 1, 2 return (KEYS[1]):len() + t.a + -t[2]",
            ":5\r\n",
        ),
        ("return type(redis.call 'TIME')", "$5\r\ntable\r\n"),
        (
            "local s = 'a' .. 'b' return cjson.encode{s}",
            "$6\r\n[\"ab\"]\r\n",
        ),
        ("return", "$-1\r\n"),
    ];
    check_scripts("kept", &scripts);
}

#[test]
fn scripts_use_other_keys_in_many_ways() {
    let third = "$1\r\n3\r\n";
    let many = "local k0 = ARGV[1] ".to_string()
        + &(1..30).map(|n| format!("local k{n} ")).collect::<String>()
        + &(1..30)
            .rev()
            .map(|n| format!("k{n} = k{} ", n - 1))
            .collect::<String>()
        + "for _ = 1, 30 do "
        + &(1..30)
            .rev()
            .map(|n| format!("k{n} = k{} ", n - 1))
            .collect::<String>()
        + "end return redis.call('GET', k29)";
    let deep = format!(
        "return {}redis.call('GET', ARGV[1]){}",
        "(".repeat(120),
        ")".repeat(120)
    );
    let scripts = [
        (
            "local k = KEYS[1] k = ARGV[1] return redis.call('GET', k)",
            third,
        ),
        (
            "local k = KEYS[1] do local k = ARGV[1] return redis.call('GET', k) end",
            third,
        ),
        (
            "local k, l = KEYS[1] k, l = ARGV[1], 2, 3 return redis.call('GET', k)",
            third,
        ),
        (
            "local k, l = KEYS[1], 2, 3 k, l = l, ARGV[1] return redis.call('GET', l)",
            third,
        ),
        (
            "local a, b = KEYS[1] a, b = unpack(KEYS) return redis.call('GET', b)",
            "$1\r\n2\r\n",
        ),
        (
            "local t = KEYS t[1] = ARGV[1] return redis.call('GET', KEYS[1])",
            third,
        ),
        (
            "table.insert(KEYS, 1, ARGV[1]) return redis.call('GET', KEYS[1])",
            third,
        ),
        (
            "local t = {KEYS} t[1][1] = ARGV[1] return redis.call('GET', KEYS[1])",
            third,
        ),
        (
            "local t t = KEYS t = {ARGV[1]} return redis.call('GET', t[1])",
            third,
        ),
        (
            "local function get(k) return redis.call('GET', k) end get(KEYS[1]) return get(ARGV[1])",
            third,
        ),
        (
            "local function get(k) return redis.call('GET', k) end local s, r = pcall(get, ARGV[1]) return r",
            third,
        ),
        (
            "local get function get(k) return redis.call('GET', k) end return get(ARGV[1])",
            third,
        ),
        (
            "local t = {} function t.get(k) return redis.call('GET', k) end return t.get(ARGV[1])",
            third,
        ),
        ("local r = redis return r.call('GET', ARGV[1])", third),
        (
            "return redis.call('GET', KEYS[1] and ARGV[1] or KEYS[2])",
            third,
        ),
        (
            "for _, k in ipairs(ARGV) do return redis.call('GET', k) end",
            third,
        ),
        (
            "for _, k in pairs{ARGV[1]} do return redis.call('GET', k) end",
            third,
        ),
        (
            "return loadstring('return redis.call(\"GET\", ARGV[1])')()",
            third,
        ),
        ("local name = 'GET' return redis.call(name, ARGV[1])", third),
        ("return #redis.call('SCAN', 0)", ":2\r\n"),
        (&many, third),
        (&deep, third),
    ];
    check_scripts("other", &scripts);
}

#[test]
fn scripts_with_mistakes_change_nothing() {
    on_connection(|connection| {
        run(connection, "SET kept:4 1", OK);
        for script in [
            "local = 1",
            "return 'a",
            "return 'a\n'",
            "return [[a",
            "--[[ a",
            "return 1 ? 2",
            "return (1",
            "local function a(",
            "return {1",
            "x = 1",
            "KEYS = {ARGV[1]} return redis.call('INCR', KEYS[1])",
            "return redis.call()",
        ] {
            let words = [b"EVAL", script.as_bytes(), b"1", b"kept:4", b"kept:5"];
            connection.send(&request(&words));
            assert_eq!(connection.receive_exactly(1), b"-", "{script}");
            while connection.receive_exactly(1) != b"\n" {}
        }
        get(connection, b"kept:4", b"$1\r\n1\r\n");
    });
}

#[test]
fn functions_name_their_keys_in_many_styles() {
    on_connection(|connection| {
        call(
            connection,
            &["FUNCTION", "LOAD", "REPLACE", LIBRARY],
            "$4\r\nkept\r\n",
        );
        run(connection, "MSET kept:6 6 kept:7 7", OK);
        run(connection, "FCALL kept_add 1 kept:6 2", b":8\r\n");
        run(connection, "FCALL kept_all 2 kept:6 kept:7", b":2\r\n");
        run(connection, "FCALL kept_table 1 kept:6", b"$1\r\n9\r\n");
        run(connection, "DEL kept:6 kept:7", b":2\r\n");
    });
}
