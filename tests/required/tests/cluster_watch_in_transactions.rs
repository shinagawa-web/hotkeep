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
fn watch_in_a_transaction_is_refused_before_its_slot_is_checked() {
    let servers = start("5061", "MIGRATING");
    let mut connection = servers[0].connect("watch: ");
    for line in ["WATCH b bar", "WATCH foo", "WATCH bar", "WATCH b"] {
        run(&mut connection, "MULTI", OK);
        run(&mut connection, "GET b", QUEUED);
        run(
            &mut connection,
            line,
            b"-ERR Command 'watch' not allowed inside a transaction\r\n",
        );
        run(
            &mut connection,
            "EXEC",
            b"-EXECABORT Transaction discarded because of previous errors.\r\n",
        );
    }
}
