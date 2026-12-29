use support::{Connection, MISSING, OK, array, exchange, on_connection, request, run};

fn copy(connection: &mut Connection, key: &str) -> String {
    let copy = format!("{key}:copy");
    connection.send(&request(&[b"DUMP", key.as_bytes()]));
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&length).unwrap().trim_end();
    let length: usize = length.strip_prefix('$').unwrap().parse().unwrap();
    let dumped = connection.receive_exactly(length + 2);
    let words = [b"RESTORE", copy.as_bytes(), b"0", &dumped[..length]];
    exchange(connection, &request(&words), OK);
    copy
}

#[test]
fn a_hash_with_paths_is_restored() {
    on_connection(|connection| {
        let line = "PHMSET paths a FIELDS 1 f 1 a/b FIELDS 2 f 2 g 3 ab FIELDS 1 f 4";
        run(connection, line, OK);
        let copy = copy(connection, "paths");
        run(connection, &format!("TYPE {copy}"), b"+pathhash\r\n");
        run(connection, &format!("PHPATHCOUNT {copy} a"), b":3\r\n");
        let get = format!("PHGETALL {copy} a/b");
        run(connection, &get, &array(&["f", "2", "g", "3"]));
        run(connection, &format!("PHSET {copy} a/b FIELDS 1 f 5"), OK);
        run(connection, &get, &array(&["f", "5", "g", "3"]));
        run(connection, "PHSET paths a/b FNX FIELDS 1 f 6", MISSING);
        let reply = array(&["f", "2", "g", "3"]);
        run(connection, "PHGETALL paths a/b", &reply);
    });
}
