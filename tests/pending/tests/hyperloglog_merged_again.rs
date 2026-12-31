use support::{Connection, request, run, start_server};

const OK: &[u8] = b"+OK\r\n";
const ONE: &[u8] = b":1\r\n";
const WRONG_TYPE: &[u8] = b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";

fn add(connection: &mut Connection, key: &str, count: usize) {
    let elements: Vec<_> = (0..count).map(|number| format!("{key}-{number}")).collect();
    let mut words = vec![b"PFADD".as_slice(), key.as_bytes()];
    words.extend(elements.iter().map(String::as_bytes));
    connection.send(&request(&words));
    assert_eq!(connection.receive_exactly(ONE.len()), ONE);
}

fn count(connection: &mut Connection, keys: &str) -> Vec<u8> {
    connection.send(format!("PFCOUNT {keys}\r\n").as_bytes());
    let mut reply = Vec::new();
    while !reply.ends_with(b"\n") {
        reply.extend(connection.receive_exactly(1));
    }
    reply
}

fn add_all(connection: &mut Connection) {
    for (key, size) in [("a", 5000), ("b", 6000), ("c", 7000), ("few", 300)] {
        add(connection, key, size);
    }
    run(connection, "PFMERGE target a", OK);
}

#[test]
fn a_large_target_takes_more_at_each_merge() {
    let server = start_server();
    let connection = &mut server.connect("");
    for sources in [
        "b", "few", "b c", "b few c", "target b", "b b none", "none", "",
    ] {
        run(connection, "FLUSHALL", OK);
        add_all(connection);
        run(connection, format!("PFMERGE target {sources}").trim(), OK);
        let wanted = count(connection, &format!("a {sources}"));
        assert_eq!(count(connection, "target other"), wanted, "{sources}");
        assert_eq!(count(connection, "target"), wanted, "{sources}");
    }
}

#[test]
fn a_large_target_stays_after_an_error_and_keeps_its_expiry() {
    let server = start_server();
    let connection = &mut server.connect("");
    add_all(connection);
    run(connection, "EXPIREAT target 9999999999", ONE);
    run(connection, "RPUSH list 1", ONE);
    run(connection, "PFMERGE target b list", WRONG_TYPE);
    let before = count(connection, "a none");
    assert_eq!(count(connection, "target none"), before);
    run(connection, "PFMERGE target b", OK);
    let after = count(connection, "a b");
    assert_eq!(count(connection, "target none"), after);
    run(connection, "EXPIRETIME target", b":9999999999\r\n");
}
