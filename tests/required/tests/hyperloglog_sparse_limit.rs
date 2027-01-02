use support::{Connection, OwnServer, array, run, start_server, start_server_with};

const OK: &[u8] = b"+OK\r\n";
const ONE: &[u8] = b":1\r\n";
const NAME: &str = "hll-sparse-max-bytes";
const DENSE_LENGTH: &[u8] = b":12304\r\n";

fn limit(connection: &mut Connection, value: &str) {
    run(connection, &format!("CONFIG SET {NAME} {value}"), OK);
}

fn expect(connection: &mut Connection, value: &str) {
    let wanted = array(&[NAME, value]);
    run(connection, &format!("CONFIG GET {NAME}"), &wanted);
}

fn length(connection: &mut Connection, key: &str) -> usize {
    connection.send(format!("STRLEN {key}\r\n").as_bytes());
    let mut line = String::new();
    while !line.ends_with("\r\n") {
        line.push(connection.receive_exactly(1)[0].into());
    }
    line.trim().trim_start_matches(':').parse().unwrap()
}

fn longest_sparse(server: &OwnServer) -> usize {
    let connection = &mut server.connect("");
    let mut longest = 0;
    for number in 0..4000 {
        connection.send(format!("PFADD grows {number}\r\n").as_bytes());
        connection.receive_exactly(4);
        match length(connection, "grows") {
            12304 => return longest,
            found => longest = longest.max(found),
        }
    }
    panic!("the key stays sparse with {longest} bytes");
}

#[test]
fn the_limit_can_be_read_and_changed() {
    let server = start_server();
    let connection = &mut server.connect("");
    expect(connection, "3000");
    for (value, shown) in [("0", "0"), ("2kb", "2048"), ("100000", "100000")] {
        limit(connection, value);
        expect(connection, shown);
    }
    for value in ["-1", "many"] {
        connection.send(format!("CONFIG SET {NAME} {value}\r\n").as_bytes());
        let start = format!("-ERR CONFIG SET failed (possibly related to argument '{NAME}')");
        let found = connection.receive_exactly(start.len());
        assert_eq!(String::from_utf8_lossy(&found), start);
        drop(std::mem::replace(connection, server.connect("")));
    }
    expect(connection, "100000");
}

#[test]
fn a_key_over_the_limit_becomes_dense() {
    for bytes in [100, 500, 3000] {
        let server = start_server_with(&[&format!("--{NAME}"), &bytes.to_string()], &[]);
        let longest = longest_sparse(&server);
        assert!((bytes - 3..=bytes).contains(&longest), "{bytes}: {longest}");
    }
}

#[test]
fn a_lower_limit_counts_from_the_next_longer_value() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "PFADD kept a b c d e d g h i j k", ONE);
    let before = length(connection, "kept");
    limit(connection, "30");
    run(connection, "PFADD kept a", b":0\r\n");
    assert_eq!(length(connection, "kept"), before);
    run(connection, "PFADD kept new_element", ONE);
    run(connection, "STRLEN kept", DENSE_LENGTH);
    run(connection, "PFCOUNT kept", b":11\r\n");
}

#[test]
fn merged_keys_have_the_limit_too() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(connection, "PFADD one a b c", ONE);
    run(connection, "PFADD two d e f", ONE);
    run(connection, "PFMERGE sparse one two", OK);
    assert!(length(connection, "sparse") < 100);
    limit(connection, "20");
    run(connection, "PFMERGE dense one two", OK);
    run(connection, "STRLEN dense", DENSE_LENGTH);
    run(connection, "PFCOUNT dense", b":6\r\n");
}
