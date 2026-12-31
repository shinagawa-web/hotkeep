use support::{Connection, OK, OwnServer, array, request, run, start_cluster_with_replicas};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ONE: &[u8] = b":1\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";

fn confirmed(kind: &str, count: usize) -> Vec<u8> {
    let length = kind.len();
    format!("*3\r\n${length}\r\n{kind}\r\n$1\r\nb\r\n:{count}\r\n").into_bytes()
}

fn message(kind: &str, text: &str) -> Vec<u8> {
    array(&[kind, "b", text])
}

fn moved(primary: &OwnServer) -> Vec<u8> {
    format!("-MOVED 3300 127.0.0.1:{}\r\n", primary.port()).into_bytes()
}

fn connect(servers: &[OwnServer]) -> Vec<Connection> {
    servers.iter().map(|one| one.connect("member: ")).collect()
}

fn expect_messages(subscriber: &mut Connection, mut expected: Vec<Vec<u8>>) {
    expected.sort();
    let receive = |message: &Vec<u8>| subscriber.receive_exactly(message.len());
    let mut received: Vec<_> = expected.iter().map(receive).collect();
    received.sort();
    assert_eq!(received, expected);
    subscriber.expect_nothing_more();
}

#[test]
fn every_member_of_a_shard_sends_and_gets_messages() {
    let servers = start_cluster_with_replicas(2, &[0, 0, 1]);
    let mut members = connect(&servers);
    let mut subscribers = connect(&servers);
    let mut listeners = connect(&servers);
    for listener in &mut listeners {
        run(listener, "SUBSCRIBE b", &confirmed("subscribe", 1));
    }
    for number in [0, 2, 3] {
        let subscriber = &mut subscribers[number];
        run(subscriber, "SSUBSCRIBE b", &confirmed("ssubscribe", 1));
    }
    let mut expected = Vec::new();
    for number in [0, 2, 3] {
        let member = &mut members[number];
        run(member, &format!("SPUBLISH b {number}-1"), ONE);
        run(member, "MULTI", OK);
        run(member, "PING", QUEUED);
        run(member, &format!("SPUBLISH b {number}-2"), QUEUED);
        run(member, "EXEC", b"*2\r\n+PONG\r\n:1\r\n");
        let script = format!("return redis.call('spublish', 'b', '{number}-3')");
        member.send(&request(&[b"EVAL", script.as_bytes(), b"0"]));
        member.expect_reply(ONE);
        let texts = [1, 2, 3].map(|way| format!("{number}-{way}"));
        expected.extend(texts.map(|text| message("smessage", &text)));
    }
    let moved = moved(&servers[0]);
    for number in [1, 4] {
        let member = &mut members[number];
        for line in ["SSUBSCRIBE b", "SPUBLISH b text", "SUNSUBSCRIBE b"] {
            run(member, line, &moved);
        }
        run(member, "MULTI", OK);
        run(member, "SPUBLISH b text", &moved);
        run(member, "EXEC", ABORTED);
    }
    for number in [0, 2, 3] {
        expect_messages(&mut subscribers[number], expected.clone());
        let left = confirmed("sunsubscribe", 0);
        run(&mut subscribers[number], "SUNSUBSCRIBE b", &left);
    }
    for (number, member) in members.iter_mut().enumerate() {
        run(member, &format!("PUBLISH b {number}-4"), ONE);
    }
    let ends = (0..5).map(|number| message("message", &format!("{number}-4")));
    let ends: Vec<_> = ends.collect();
    for listener in &mut listeners {
        expect_messages(listener, ends.clone());
    }
}

#[test]
fn a_transaction_of_a_replica_reads_only_after_readonly() {
    let servers = start_cluster_with_replicas(1, &[0]);
    let mut replica = servers[1].connect("replica: ");
    let moved = moved(&servers[0]);
    run(&mut replica, "MULTI", OK);
    run(&mut replica, "GET b", &moved);
    run(&mut replica, "SPUBLISH b text", QUEUED);
    run(&mut replica, "EXEC", ABORTED);
    run(&mut replica, "READONLY", OK);
    run(&mut replica, "MULTI", OK);
    run(&mut replica, "GET b", QUEUED);
    run(&mut replica, "SPUBLISH b text", QUEUED);
    run(&mut replica, "EXEC", b"*2\r\n$-1\r\n:0\r\n");
}
