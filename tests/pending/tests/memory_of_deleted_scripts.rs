use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, bulk, exchange, on_connections, request};

const SIZE: usize = 3_000_000;
const LEFT: usize = 1_000_000;
const CLIENTS: usize = 8;
const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);

fn used_memory(connection: &mut Connection) -> usize {
    connection.send(&request(&[b"INFO", b"memory"]));
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&length[1..]).unwrap().trim_end();
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    let text = String::from_utf8(text).unwrap();
    let mut lines = text.lines();
    let number = lines.find_map(|line| line.strip_prefix("used_memory:"));
    number.unwrap().parse().unwrap()
}

fn expect_memory_back(connection: &mut Connection, most: usize) {
    let start = Instant::now();
    let mut used = used_memory(connection);
    while used > most {
        assert!(start.elapsed() < LIMIT, "{used} bytes are used, not {most}");
        sleep(PAUSE);
        used = used_memory(connection);
    }
}

fn eval_everywhere(connections: &mut [Connection], script: &str, reply: &[u8]) {
    let eval = request(&[b"EVAL", script.as_bytes(), b"0"]);
    for connection in connections {
        exchange(connection, &eval, reply);
    }
}

fn check(connections: &mut [Connection], code: &str, removal: &[&[u8]]) {
    let most = used_memory(&mut connections[0]) + LEFT;
    let load = request(&[b"FUNCTION", b"LOAD", code.as_bytes()]);
    exchange(&mut connections[0], &load, &bulk(b"large"));
    for connection in &mut *connections {
        let call = request(&[b"FCALL", b"large", b"0"]);
        exchange(connection, &call, b":1\r\n");
    }
    exchange(&mut connections[0], &request(removal), OK);
    expect_memory_back(&mut connections[0], most);
}

#[test]
fn memory_of_deleted_scripts_is_given_back() {
    let text = "x".repeat(SIZE);
    let described = format!(
        "#!lua name=large\nredis.register_function{{function_name = 'large', \
         description = '{text}', callback = function() return 1 end}}"
    );
    let with_text = format!(
        "#!lua name=large\nlocal text = '{text}' \
         redis.register_function('large', function() return #text / #text end)"
    );
    on_connections(CLIENTS, |connections| {
        eval_everywhere(connections, "return 1", b":1\r\n");
        for code in [&described, &with_text] {
            check(connections, code, &[b"FUNCTION", b"DELETE", b"large"]);
            check(connections, code, &[b"FUNCTION", b"FLUSH"]);
        }
        let most = used_memory(&mut connections[0]) + LEFT;
        let script = format!("local text = '{text}' return #text / #text");
        eval_everywhere(connections, &script, b":1\r\n");
        exchange(&mut connections[0], &request(&[b"SCRIPT", b"FLUSH"]), OK);
        expect_memory_back(&mut connections[0], most);
        eval_everywhere(connections, "return 1", b":1\r\n");
        check_others_stay(connections);
    });
}

fn check_others_stay(connections: &mut [Connection]) {
    for name in ["kept", "removed"] {
        let code = format!(
            "#!lua name={name}\nlocal calls = 0 redis.register_function('{name}', \
                 function() calls = calls + 1 return calls end)"
        );
        let load = request(&[b"FUNCTION", b"LOAD", code.as_bytes()]);
        exchange(&mut connections[0], &load, &bulk(name.as_bytes()));
    }
    let call = request(&[b"FCALL", b"kept", b"0"]);
    exchange(&mut connections[0], &call, b":1\r\n");
    let delete = request(&[b"FUNCTION", b"DELETE", b"removed"]);
    exchange(&mut connections[0], &delete, OK);
    exchange(&mut connections[0], &call, b":2\r\n");
}
