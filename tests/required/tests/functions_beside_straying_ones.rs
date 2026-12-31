use support::{Connection, OK, exchange, on_connection, request, run};

const LIBRARY: &str = "#!lua name=beside\n\
    local saved\n\
    local function get(key) local call = redis.call return call('GET', key) end\n\
    local function keep(key, other) local kept = key saved = function() return get(kept) end end\n\
    redis.register_function('beside_good', function(keys, args) return get(keys[1]) end)\n\
    redis.register_function('beside_bad', function(keys, args) return get(args[1]) end)\n\
    redis.register_function{function_name='beside_move', callback=function(keys, args)\n\
    redis.call('RENAME', keys[1], keys[2]) return get(keys[2]) end}\n\
    redis.register_function{function_name='beside_change', callback=function(keys, args)\n\
    keys[1] = args[1] return get(keys[1]) end}\n\
    redis.register_function('beside_keep', function(keys, args)\n\
    keep(args[1], tostring(1)) return 1 end)\n\
    redis.register_function('beside_kept', function(keys, args) return saved() end)";
const WRAPPED: &str = "#!lua name=beside_wrapped\n\
    local function add(name, callback) server.register_function(name, callback) end\n\
    add('beside_wrapped', function(keys, args) return redis.call('GET', keys[1]) end)";
const UNKNOWN: &str = "#!lua name=beside_unknown\n\
    local all = {name = 'beside_unknown', callback = function(keys, args) return redis.call('GET', args[1]) end}\n\
    redis.register_function(all.name, all.callback)";

fn load(connection: &mut Connection, library: &str, reply: &str) {
    let words = [b"FUNCTION", &b"LOAD"[..], b"REPLACE", library.as_bytes()];
    exchange(connection, &request(&words), reply.as_bytes());
}

#[test]
fn functions_find_their_keys_beside_functions_that_use_others() {
    on_connection(|connection| {
        load(connection, LIBRARY, "$6\r\nbeside\r\n");
        run(connection, "MSET beside:1 1 beside:2 2 beside:3 3", OK);
        for _ in 0..2 {
            run(connection, "FCALL beside_good 1 beside:1", b"$1\r\n1\r\n");
            let bad = "FCALL beside_bad 1 beside:1 beside:2";
            run(connection, bad, b"$1\r\n2\r\n");
            let change = "FCALL beside_change 1 beside:1 beside:3";
            run(connection, change, b"$1\r\n3\r\n");
            run(
                connection,
                "FCALL beside_keep 1 beside:1 beside:3",
                b":1\r\n",
            );
            run(connection, "FCALL beside_kept 1 beside:1", b"$1\r\n3\r\n");
        }
        let rename = "FCALL beside_move 2 beside:1 beside:2";
        run(connection, rename, b"$1\r\n1\r\n");
        run(connection, "DEL beside:1 beside:2 beside:3", b":2\r\n");
        run(connection, "FUNCTION DELETE beside", OK);
    });
}

#[test]
fn functions_find_their_keys_when_their_names_are_passed_on() {
    on_connection(|connection| {
        load(connection, WRAPPED, "$14\r\nbeside_wrapped\r\n");
        load(connection, UNKNOWN, "$14\r\nbeside_unknown\r\n");
        run(connection, "MSET beside:4 4 beside:5 5", OK);
        run(
            connection,
            "FCALL beside_wrapped 1 beside:4",
            b"$1\r\n4\r\n",
        );
        let unknown = "FCALL beside_unknown 1 beside:4 beside:5";
        run(connection, unknown, b"$1\r\n5\r\n");
        run(connection, "DEL beside:4 beside:5", b":2\r\n");
        run(connection, "FUNCTION DELETE beside_wrapped", OK);
        run(connection, "FUNCTION DELETE beside_unknown", OK);
    });
}
