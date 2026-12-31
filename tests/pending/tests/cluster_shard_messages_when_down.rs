use support::{OK, run, start_cluster};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const DOWN: &[u8] = b"-CLUSTERDOWN The cluster is down\r\n";
const NOT_SERVED: &[u8] = b"-CLUSTERDOWN Hash slot not served\r\n";

#[test]
fn shard_channels_are_served_while_the_cluster_is_down() {
    let servers = start_cluster(2);
    let mut connection = servers[0].connect("down: ");
    let moved = format!("-MOVED 12182 127.0.0.1:{}\r\n", servers[1].port());
    run(&mut connection, "CLUSTER DELSLOTS 5061", OK);
    run(&mut connection, "GET b", DOWN);
    run(&mut connection, "SPUBLISH b text", b":0\r\n");
    run(&mut connection, "SPUBLISH bar text", NOT_SERVED);
    run(&mut connection, "SPUBLISH foo text", moved.as_bytes());
    run(&mut connection, "SSUBSCRIBE foo", moved.as_bytes());
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "SPUBLISH b text", QUEUED);
    run(&mut connection, "EXEC", b"*1\r\n:0\r\n");
    let subscribed = b"*3\r\n$10\r\nssubscribe\r\n$1\r\nb\r\n:1\r\n";
    run(&mut connection, "SSUBSCRIBE b", subscribed);
}
