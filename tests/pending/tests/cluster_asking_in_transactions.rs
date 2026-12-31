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

fn refusal(word: &str, slot: &str, other: &OwnServer) -> Vec<u8> {
    format!("-{word} {slot} 127.0.0.1:{}\r\n", other.port()).into_bytes()
}

#[test]
fn asking_in_a_transaction_does_not_open_a_slot() {
    let servers = start("12182", "IMPORTING");
    let moved = refusal("MOVED", "12182", &servers[1]);
    let mut connection = servers[0].connect("asking: ");
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "ASKING", QUEUED);
    run(&mut connection, "GET foo", &moved);
    run(&mut connection, "DISCARD", OK);
    run(&mut connection, "ASKING", OK);
    run(&mut connection, "GET foo", b"$-1\r\n");
}
