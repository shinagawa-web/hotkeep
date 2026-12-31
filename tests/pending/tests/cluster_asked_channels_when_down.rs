use support::{OK, request, run, start_cluster};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const DOWN: &[u8] = b"-CLUSTERDOWN The cluster is down\r\n";

#[test]
fn asked_channels_of_a_coming_slot_are_served_while_the_cluster_is_down() {
    let servers = start_cluster(2);
    let mut connection = servers[0].connect("down: ");
    let moved = format!("-MOVED 12182 127.0.0.1:{}\r\n", servers[1].port());
    let mut other = servers[1].connect("other: ");
    other.send(&request(&[b"CLUSTER", b"MYID"]));
    let id = other.receive_exactly(47);
    let id = str::from_utf8(&id[5..45]).unwrap();
    let import = format!("CLUSTER SETSLOT 12182 IMPORTING {id}");
    run(&mut connection, &import, OK);
    run(&mut connection, "CLUSTER DELSLOTS 5061", OK);
    run(&mut connection, "GET b", DOWN);
    run(&mut connection, "SPUBLISH foo text", moved.as_bytes());
    run(&mut connection, "ASKING", OK);
    run(&mut connection, "SPUBLISH foo text", b":0\r\n");
    run(&mut connection, "ASKING", OK);
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "SPUBLISH foo text", QUEUED);
    run(&mut connection, "EXEC", b"*1\r\n:0\r\n");
    run(&mut connection, "ASKING", OK);
    let subscribed = b"*3\r\n$10\r\nssubscribe\r\n$3\r\nfoo\r\n:1\r\n";
    run(&mut connection, "SSUBSCRIBE foo", subscribed);
}
