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
fn consumer_groups_are_restored() {
    on_connection(|connection| {
        for number in 1..=3 {
            let line = format!("XADD groups {number}-0 f {number}");
            run(connection, &line, &bulk(format!("{number}-0").as_bytes()));
        }
        run(connection, "XGROUP CREATE groups first 0", OK);
        run(connection, "XGROUP CREATE groups second 3-0", OK);
        run(
            connection,
            "XREADGROUP GROUP first one COUNT 2 STREAMS groups >",
            b"*1\r\n*2\r\n$6\r\ngroups\r\n*2\r\n\
              *2\r\n$3\r\n1-0\r\n*2\r\n$1\r\nf\r\n$1\r\n1\r\n\
              *2\r\n$3\r\n2-0\r\n*2\r\n$1\r\nf\r\n$1\r\n2\r\n",
        );
        run(
            connection,
            "XGROUP CREATECONSUMER groups first two",
            b":1\r\n",
        );
        let copy = copy(connection, "groups");
        run(
            connection,
            &format!("XPENDING {copy} first"),
            b"*4\r\n:2\r\n$3\r\n1-0\r\n$3\r\n2-0\r\n*1\r\n*2\r\n$3\r\none\r\n$1\r\n2\r\n",
        );
        run(connection, &format!("XACK {copy} first 1-0"), b":1\r\n");
        run(
            connection,
            &format!("XREADGROUP GROUP first two STREAMS {copy} >"),
            b"*1\r\n*2\r\n$11\r\ngroups:copy\r\n*1\r\n\
              *2\r\n$3\r\n3-0\r\n*2\r\n$1\r\nf\r\n$1\r\n3\r\n",
        );
        let line = format!("XGROUP DELCONSUMER {copy} first one");
        run(connection, &line, b":1\r\n");
        run(
            connection,
            &format!("XGROUP DESTROY {copy} second"),
            b":1\r\n",
        );
        run(connection, "XGROUP DELCONSUMER groups first one", b":2\r\n");
    });
}
