use support::{exchange, key, on_connection, request, run};

const FIELDS: usize = 10_000;

#[test]
fn a_large_hash_is_removed_whole() {
    let fields: Vec<_> = (0..FIELDS).map(|number| key("field", number)).collect();
    on_connection(|connection| {
        for command in ["DEL", "UNLINK"] {
            let mut words: Vec<&[u8]> = vec![b"HSET", b"deleted-hash"];
            words.extend(fields.iter().flat_map(|field| [&field[..], b"value"]));
            exchange(connection, &request(&words), b":10000\r\n");
            run(connection, &format!("{command} deleted-hash"), b":1\r\n");
            run(connection, "EXISTS deleted-hash", b":0\r\n");
            run(connection, &format!("{command} deleted-hash"), b":0\r\n");
        }
    });
}
