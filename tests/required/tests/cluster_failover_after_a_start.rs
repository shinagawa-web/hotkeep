use support::{OK, run, start_cluster_with_replicas};

#[test]
fn a_replica_that_just_started_again_takes_a_failover() {
    let servers = start_cluster_with_replicas(3, &[0]);
    servers[3].start_again();
    let mut replica = servers[3].connect("replica: ");
    run(&mut replica, "CLUSTER FAILOVER", OK);
}
