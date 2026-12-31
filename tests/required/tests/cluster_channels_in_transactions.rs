use support::{OK, OwnServer, request, run, start_cluster};

const QUEUED: &[u8] = b"+QUEUED\r\n";

fn start(slot: &str, action: &str) -> [OwnServer; 2] {
    let servers: [OwnServer; 2] = start_cluster(2).try_into().ok().unwrap();
    let mut other = servers[1].connect("other: ");
    other.send(&request(&[b"CLUSTER", b"MYID"]));
    let id = other.receive_exactly(47);
    let id = str::from_utf8(&id[5..45]).unwrap();
    let mut connection = servers[0].connect("start: ");
    let line = format!("CLUSTER SETSLOT {slot} {action} {id}");
    run(&mut connection, &line, OK);
    servers
}

#[test]
fn transactions_with_channels_do_not_look_for_missing_keys() {
    let servers = start("5061", "MIGRATING");
    let mut connection = servers[0].connect("channels: ");
    for (line, reply) in [
        ("SPUBLISH bar text", &b":0\r\n"[..]),
        ("PUBLISH other text", b":0\r\n"),
        ("PUBSUB NUMPAT", b":0\r\n"),
        (
            "PUNSUBSCRIBE a",
            b"*3\r\n$12\r\npunsubscribe\r\n$1\r\na\r\n:0\r\n",
        ),
    ] {
        run(&mut connection, "MULTI", OK);
        run(&mut connection, line, QUEUED);
        run(&mut connection, "EXISTS bar", QUEUED);
        run(
            &mut connection,
            "EXEC",
            &[b"*2\r\n", reply, b":0\r\n"].concat(),
        );
    }
}
