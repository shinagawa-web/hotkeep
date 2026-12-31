use support::{OK, OwnServer, request, run, start_cluster};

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
fn a_key_that_is_named_twice_is_one_key_in_a_move() {
    let servers = start("12182", "IMPORTING");
    let mut connection = servers[0].connect("twice: ");
    run(&mut connection, "ASKING", OK);
    run(&mut connection, "EXISTS foo foo", b":0\r\n");
    run(&mut connection, "ASKING", OK);
    let error = b"-TRYAGAIN Multiple keys request during rehashing of slot\r\n";
    run(&mut connection, "EXISTS foo {foo}2 foo", error);
}
