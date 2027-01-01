use support::{OK, run, start_cluster_with_replicas};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const NOT_RUN: &[u8] = b"*-1\r\n";
const CROSS_SLOT: &[u8] = b"-CROSSSLOT Keys in request don't hash to the same slot\r\n";

#[test]
fn a_replica_looks_at_keys_of_conditions_in_a_transaction_for_channels() {
    let servers = start_cluster_with_replicas(2, &[1]);
    let mut primary = servers[1].connect("primary: ");
    let mut replica = servers[2].connect("replica: ");
    run(&mut primary, "SET {foo}present value", OK);
    run(&mut primary, "WAIT 1 5000", b":1\r\n");
    let moved = format!("-MOVED 12182 127.0.0.1:{}\r\n", servers[1].port());
    let other = format!("-MOVED 3300 127.0.0.1:{}\r\n", servers[0].port());
    let [moved, other] = [moved.as_bytes(), other.as_bytes()];
    let sent = b"*1\r\n:0\r\n";
    for (queued, conditions, reply) in [
        (&["PUBLISH a 1"][..], "NX foo", &sent[..]),
        (&["PUBLISH a 1"], "NX foo NX foo", sent),
        (&["PUBLISH a 1"], "NX foo XX {foo}present", sent),
        (&["PUBLISH a 1"], "IFEQ {foo}present value", sent),
        (&["PUBLISH a 1"], "XX foo", NOT_RUN),
        (&["PUBLISH a 1"], "NX {foo}present", NOT_RUN),
        (&["PUBLISH a 1"], "NX {b}", other),
        (&["PUBLISH a 1"], "NX foo NX {b}", CROSS_SLOT),
        (&["SPUBLISH foo 1"], "NX foo", sent),
        (&["SPUBLISH foo 1"], "NX {b}", CROSS_SLOT),
        (&["PUBSUB NUMPAT"], "NX foo", sent),
        (&["PING", "PUBLISH a 1"], "NX foo", b"*2\r\n+PONG\r\n:0\r\n"),
        (&["PUBLISH a 1", "PING"], "NX foo", b"*2\r\n:0\r\n+PONG\r\n"),
        (&["PING"], "NX foo", moved),
        (&[], "NX foo", moved),
    ] {
        println!("{queued:?}, {conditions}");
        run(&mut replica, "MULTI", OK);
        for line in queued {
            run(&mut replica, line, QUEUED);
        }
        run(&mut replica, &format!("EXEC {conditions}"), reply);
    }
}

#[test]
fn a_changed_key_sends_conditions_on_a_replica_to_the_primary() {
    let servers = start_cluster_with_replicas(2, &[1]);
    let mut primary = servers[1].connect("primary: ");
    let mut replica = servers[2].connect("replica: ");
    let moved = format!("-MOVED 12182 127.0.0.1:{}\r\n", servers[1].port());
    for (is_changed, reply) in [(false, &b"*1\r\n:0\r\n"[..]), (true, moved.as_bytes())] {
        println!("changed: {is_changed}");
        run(&mut replica, "READONLY", OK);
        run(&mut replica, "WATCH {foo}watched", OK);
        run(&mut replica, "READWRITE", OK);
        if is_changed {
            run(&mut primary, "SET {foo}watched value", OK);
            run(&mut primary, "WAIT 1 5000", b":1\r\n");
        }
        run(&mut replica, "MULTI", OK);
        run(&mut replica, "PUBLISH a 1", QUEUED);
        run(&mut replica, "EXEC NX foo", reply);
    }
}
