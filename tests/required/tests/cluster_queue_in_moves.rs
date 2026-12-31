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
fn missing_keys_are_looked_for_when_a_transaction_runs() {
    let servers = start("5061", "MIGRATING");
    let ask = refusal("ASK", "5061", &servers[1]);
    let mut connection = servers[0].connect("queue: ");
    run(&mut connection, "GET bar", &ask);
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "GET bar", QUEUED);
    run(&mut connection, "DEL bar {bar}2", QUEUED);
    run(&mut connection, "EXEC", &ask);
}
