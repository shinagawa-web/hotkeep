use support::{Connection, exchange, on_connection, request};

const TAKEN: &[u8] = b"-ERR Library 'name_taken' already exists\r\n";

fn load(connection: &mut Connection, code: &str, reply: &[u8]) {
    println!("{code}");
    let code = format!("#!lua name=name_taken\n{code}");
    let load = request(&[b"FUNCTION", b"LOAD", code.as_bytes()]);
    exchange(connection, &load, reply);
}

#[test]
fn a_taken_name_is_refused_before_the_code_runs() {
    on_connection(|connection| {
        let good = "redis.register_function('name_taken', function() end)";
        load(connection, good, b"$10\r\nname_taken\r\n");
        load(connection, good, TAKEN);
        load(connection, "return 1", TAKEN);
        load(connection, "wrong (", TAKEN);
        load(connection, "redis.register_function('a b', 1)", TAKEN);
    });
}
