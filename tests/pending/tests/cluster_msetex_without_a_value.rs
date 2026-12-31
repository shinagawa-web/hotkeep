use support::{run, start_cluster};

#[test]
fn msetex_without_the_last_value_is_refused_before_the_slot() {
    let servers = start_cluster(1);
    let mut connection = servers[0].connect("msetex: ");
    run(
        &mut connection,
        "MSETEX 2 a value b",
        b"-ERR syntax error\r\n",
    );
    run(
        &mut connection,
        "MSETEX 2 a value b value",
        b"-CROSSSLOT Keys in request don't hash to the same slot\r\n",
    );
}
