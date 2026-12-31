use support::{run, start_cluster_with_replicas};

#[test]
fn a_replica_names_the_command_that_changes_slots() {
    let servers = start_cluster_with_replicas(1, &[0]);
    let mut replica = servers[1].connect("replica: ");
    let slots = b"-ERR Please use ADDSLOTS/DELSLOTS only with primaries.\r\n";
    let ranges = b"-ERR Please use ADDSLOTSRANGE/DELSLOTSRANGE only with primaries.\r\n";
    for word in ["ADDSLOTS", "DELSLOTS"] {
        run(&mut replica, &format!("CLUSTER {word} 1"), slots);
        run(&mut replica, &format!("CLUSTER {word}RANGE 1 2"), ranges);
        run(&mut replica, &format!("CLUSTER {word}RANGE x y"), ranges);
        let name = word.to_lowercase();
        let half = format!("-ERR wrong number of arguments for 'cluster|{name}range' command\r\n");
        let line = format!("CLUSTER {word}RANGE 1 2 3");
        run(&mut replica, &line, half.as_bytes());
    }
}
