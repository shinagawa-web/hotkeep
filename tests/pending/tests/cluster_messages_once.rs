use support::{Connection, OK, array, request, run, start_cluster_with_replicas};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const SUBSCRIBED: &[u8] = b"*3\r\n$9\r\nsubscribe\r\n$3\r\nbig\r\n:1\r\n";

fn receive(subscriber: &mut Connection, count: usize) -> Vec<Vec<u8>> {
    let length = message("one").len();
    let mut messages: Vec<_> = (0..count)
        .map(|_| subscriber.receive_exactly(length))
        .collect();
    messages.sort();
    messages
}

fn message(text: &str) -> Vec<u8> {
    array(&["message", "big", text])
}

fn publish_in_every_way(connection: &mut Connection, texts: [&str; 3]) {
    let [alone, in_multi, in_script] = texts;
    run(connection, &format!("PUBLISH big {alone}"), b":1\r\n");
    run(connection, "MULTI", OK);
    run(connection, &format!("PUBLISH big {in_multi}"), QUEUED);
    run(connection, "EXEC", b"*1\r\n:1\r\n");
    let script = format!("return redis.call('publish', 'big', '{in_script}')");
    connection.send(&request(&[b"EVAL", script.as_bytes(), b"0"]));
    connection.expect_reply(b":1\r\n");
}

#[test]
fn every_member_gets_a_message_once() {
    let servers = start_cluster_with_replicas(2, &[0, 0, 1]);
    let mut members: Vec<_> = servers.iter().map(|one| one.connect("member: ")).collect();
    let mut subscribers: Vec<_> = servers
        .iter()
        .map(|one| one.connect("subscriber: "))
        .collect();
    for subscriber in &mut subscribers {
        run(subscriber, "SUBSCRIBE big", SUBSCRIBED);
    }
    publish_in_every_way(&mut members[0], ["p-1", "p-2", "p-3"]);
    publish_in_every_way(&mut members[1], ["q-1", "q-2", "q-3"]);
    publish_in_every_way(&mut members[2], ["r-1", "r-2", "r-3"]);
    for (number, key, replicas) in [(0, "b", 2), (1, "a", 1)] {
        run(&mut members[number], &format!("SET {key} 1"), OK);
        let count = format!(":{replicas}\r\n");
        let line = format!("WAIT {replicas} 10000");
        run(&mut members[number], &line, count.as_bytes());
    }
    let ends = ["z-0", "z-1", "z-2", "z-3", "z-4"];
    for (member, end) in members.iter_mut().zip(ends) {
        run(member, &format!("PUBLISH big {end}"), b":1\r\n");
    }
    let texts = [
        "p-1", "p-2", "p-3", "q-1", "q-2", "q-3", "r-1", "r-2", "r-3",
    ];
    let expected: Vec<_> = texts
        .iter()
        .chain(&ends)
        .map(|text| message(text))
        .collect();
    for subscriber in &mut subscribers {
        assert_eq!(receive(subscriber, expected.len()), expected);
        subscriber.expect_nothing_more();
    }
}
