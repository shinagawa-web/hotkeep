use support::{OwnServer, run, start_cluster_with_replicas};

const REFUSED: &[u8] = b"-ERR Target node is not a master\r\n";

fn ask_id(server: &OwnServer) -> String {
    let mut connection = server.connect("asks: ");
    connection.send(b"CLUSTER MYID\r\n");
    let reply = connection.receive_exactly(47);
    String::from_utf8(reply[5..45].to_vec()).unwrap()
}

#[test]
fn a_slot_cannot_go_to_a_replica() {
    let servers = start_cluster_with_replicas(2, &[1]);
    let replica = ask_id(&servers[2]);
    let mut connection = servers[0].connect("primary: ");
    for change in ["5 NODE", "5 MIGRATING", "9000 IMPORTING"] {
        let line = format!("CLUSTER SETSLOT {change} {replica}");
        run(&mut connection, &line, REFUSED);
    }
}
