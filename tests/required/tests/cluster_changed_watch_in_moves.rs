use support::{Connection, OK, OwnServer, request, run, start_cluster};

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

fn change_watched_key(connection: &mut Connection) {
    run(connection, "SET b value", OK);
    run(connection, "WATCH b", OK);
    run(connection, "DEL b", b":1\r\n");
}

#[test]
fn a_leaving_slot_is_looked_at_after_a_watched_key_has_changed() {
    let servers = start("5061", "MIGRATING");
    let ask = format!("-ASK 5061 127.0.0.1:{}\r\n", servers[1].port());
    let mut connection = servers[0].connect("leaving: ");
    change_watched_key(&mut connection);
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "PUBLISH channel text", QUEUED);
    run(&mut connection, "EXEC NX bar", ask.as_bytes());
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "PUBLISH channel text", QUEUED);
    run(&mut connection, "EXEC NX bar", b"*1\r\n:0\r\n");
}

#[test]
fn a_coming_slot_is_looked_at_after_a_watched_key_has_changed() {
    let servers = start("12182", "IMPORTING");
    let mut connection = servers[0].connect("coming: ");
    change_watched_key(&mut connection);
    run(&mut connection, "ASKING", OK);
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "PUBLISH channel text", QUEUED);
    run(
        &mut connection,
        "EXEC NX {foo}1 NX {foo}2",
        b"-TRYAGAIN Multiple keys request during rehashing of slot\r\n",
    );
}
