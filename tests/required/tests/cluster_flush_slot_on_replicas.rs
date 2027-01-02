use support::{Connection, OK, OwnServer, exchange, request, run, start_cluster_with_replicas};

const COUNT: &str = "CLUSTER COUNTKEYSINSLOT 5061";
const FLUSH: &str = "CLUSTER FLUSHSLOT 5061";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const READ_ONLY: &[u8] = b"-READONLY You can't write against a read only replica.\r\n";

fn start() -> (Vec<OwnServer>, Connection, Connection) {
    let servers = start_cluster_with_replicas(1, &[0]);
    let [mut primary, replica] = [0, 1].map(|number| servers[number].connect("server: "));
    for key in ["bar", "{bar}2", "foo"] {
        run(&mut primary, &format!("SET {key} value"), OK);
    }
    run(&mut primary, "WAIT 1 10000", b":1\r\n");
    (servers, primary, replica)
}

#[test]
fn a_replica_follows_its_primary() {
    let (servers, mut primary, mut replica) = start();
    let mut watcher = servers[1].connect("watcher: ");
    run(&mut watcher, "READONLY", OK);
    run(&mut watcher, "WATCH bar", OK);
    run(&mut replica, COUNT, b":2\r\n");
    run(&mut primary, FLUSH, OK);
    run(&mut primary, "WAIT 1 10000", b":1\r\n");
    run(&mut replica, COUNT, b":0\r\n");
    run(&mut replica, "DBSIZE", b":1\r\n");
    run(&mut watcher, "MULTI", OK);
    run(&mut watcher, "PING", QUEUED);
    run(&mut watcher, "EXEC", b"*-1\r\n");
}

#[test]
fn a_replica_follows_transactions_and_scripts() {
    let (_servers, mut primary, mut replica) = start();
    run(&mut primary, "MULTI", OK);
    run(&mut primary, FLUSH, QUEUED);
    run(&mut primary, "SET {bar}3 value", QUEUED);
    run(&mut primary, "EXEC", b"*2\r\n+OK\r\n+OK\r\n");
    run(&mut primary, "WAIT 1 10000", b":1\r\n");
    run(&mut replica, COUNT, b":1\r\n");
    let text = b"return redis.call('CLUSTER','FLUSHSLOT','5061')";
    exchange(&mut primary, &request(&[b"EVAL", text, b"0"]), OK);
    run(&mut primary, "WAIT 1 10000", b":1\r\n");
    run(&mut replica, COUNT, b":0\r\n");
}

#[test]
fn a_replica_does_not_flush_a_slot_itself() {
    let (_servers, _primary, mut replica) = start();
    for slot in ["5061", "5061 SYNC", "5061 NOPE", "x", "1 2 3"] {
        run(
            &mut replica,
            &format!("CLUSTER FLUSHSLOT {slot}"),
            READ_ONLY,
        );
    }
    run(&mut replica, "READONLY", OK);
    run(&mut replica, FLUSH, READ_ONLY);
    run(&mut replica, "MULTI", OK);
    run(&mut replica, FLUSH, READ_ONLY);
    let error = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
    run(&mut replica, "EXEC", error);
    let text = b"return redis.call('CLUSTER','FLUSHSLOT','5061')";
    let error = b"-READONLY You can't write against a read only replica. \
        script: on @user_script:1.\r\n";
    exchange(&mut replica, &request(&[b"EVAL", text, b"0"]), error);
    run(&mut replica, COUNT, b":2\r\n");
}
