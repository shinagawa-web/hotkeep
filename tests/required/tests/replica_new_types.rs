use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, bulk, request, run, start_server};

const READ_ONLY: &[u8] = b"-READONLY You can't write against a read only replica.\r\n";

fn answer(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let end = bulk(b"end of the reply");
    connection.send(&request(&words));
    connection.send(&request(&[b"PING", b"end of the reply"]));
    let mut reply = Vec::new();
    while !reply.ends_with(&end) {
        reply.extend(connection.receive_exactly(1));
    }
    reply.truncate(reply.len() - end.len());
    String::from_utf8(reply).unwrap()
}

fn wait_until_same(primary: &mut Connection, replica: &mut Connection, line: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let expected = answer(primary, line);
        assert!(!expected.starts_with('-'), "{line}: {expected}");
        let received = answer(replica, line);
        if received == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{line}: expected {expected}, received {received}"
        );
        sleep(Duration::from_millis(5));
    }
}

#[test]
fn streams_groups_and_paths_reach_a_replica() {
    let (first, second) = (start_server(), start_server());
    let mut primary = first.connect("primary: ");
    let mut replica = second.connect("replica: ");
    run(&mut primary, "XADD stream 1-1 f 1", &bulk(b"1-1"));
    run(&mut primary, "XADD stream 2-1 f 2", &bulk(b"2-1"));
    run(&mut primary, "XGROUP CREATE stream group 0", OK);
    answer(
        &mut primary,
        "XREADGROUP GROUP group one COUNT 1 STREAMS stream >",
    );
    run(&mut primary, "PHSET paths a/b FIELDS 1 f 1", OK);
    let follow = format!("REPLICAOF 127.0.0.1 {}", first.port());
    run(&mut replica, &follow, OK);

    let questions = [
        "XRANGE stream - +",
        "XPENDING stream group",
        "XPENDING stream group - + 10 two",
        "PHGETALL paths a/b",
        "PHPATHCOUNT paths",
    ];
    for question in &questions {
        wait_until_same(&mut primary, &mut replica, question);
    }
    run(&mut primary, "XADD stream 3-1 f 3", &bulk(b"3-1"));
    answer(&mut primary, "XREADGROUP GROUP group two STREAMS stream >");
    run(&mut primary, "XACK stream group 1-1", b":1\r\n");
    run(&mut primary, "PHSET paths a/c FIELDS 1 g 2", OK);
    for question in &questions {
        wait_until_same(&mut primary, &mut replica, question);
    }

    for line in [
        "XADD stream * f 4",
        "XDEL stream 1-1",
        "XTRIM stream MAXLEN 0",
        "XACK stream group 2-1",
        "XGROUP DESTROY stream group",
        "XREADGROUP GROUP group one STREAMS stream >",
        "PHSET paths a FIELDS 1 f 1",
        "PHDEL paths a/b f",
    ] {
        run(&mut replica, line, READ_ONLY);
    }
}
