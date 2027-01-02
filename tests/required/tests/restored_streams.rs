use support::{Connection, OK, bulk, exchange, on_connection, request, run};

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
fn a_stream_is_restored() {
    on_connection(|connection| {
        for number in 1..=300 {
            let line = format!("XADD stream {number}-1 name {number} other value");
            run(connection, &line, &bulk(format!("{number}-1").as_bytes()));
        }
        run(connection, "XADD stream 400-0 single x", &bulk(b"400-0"));
        run(connection, "XDEL stream 2-1 400-0", b":2\r\n");
        let copy = copy(connection, "stream");
        run(connection, &format!("TYPE {copy}"), b"+stream\r\n");
        run(connection, &format!("XLEN {copy}"), b":299\r\n");
        run(
            connection,
            &format!("XRANGE {copy} 1 3"),
            b"*2\r\n*2\r\n$3\r\n1-1\r\n*4\r\n$4\r\nname\r\n$1\r\n1\r\n$5\r\nother\r\n$5\r\nvalue\r\n\
              *2\r\n$3\r\n3-1\r\n*4\r\n$4\r\nname\r\n$1\r\n3\r\n$5\r\nother\r\n$5\r\nvalue\r\n",
        );
        run(
            connection,
            &format!("XADD {copy} 350-0 name x"),
            b"-ERR The ID specified in XADD is equal or smaller than the target stream top item\r\n",
        );
        let line = format!("XADD {copy} 401-0 name x");
        run(connection, &line, &bulk(b"401-0"));
        run(connection, &format!("XTRIM {copy} MAXLEN 1"), b":299\r\n");
        run(connection, "XLEN stream", b":299\r\n");
    });
}

#[test]
fn long_values_of_a_stream_are_restored() {
    on_connection(|connection| {
        for (id, length) in [("1-1", 63), ("2-1", 64), ("3-1", 4095), ("4-1", 4096)] {
            let value = "x".repeat(length);
            run(
                connection,
                &format!("XADD long {id} name {value}"),
                &bulk(id.as_bytes()),
            );
        }
        let copy = copy(connection, "long");
        for (id, length) in [("1-1", 63), ("2-1", 64), ("3-1", 4095), ("4-1", 4096)] {
            let value = "x".repeat(length);
            let entry = format!(
                "*1\r\n*2\r\n$3\r\n{id}\r\n*2\r\n$4\r\nname\r\n${length}\r\n{value}\r\n"
            );
            run(
                connection,
                &format!("XRANGE {copy} {id} {id}"),
                entry.as_bytes(),
            );
        }
    });
}
