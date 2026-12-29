use support::{OK, run, start_cluster};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const CROSS_SLOT: &[u8] = b"-CROSSSLOT Keys in request don't hash to the same slot\r\n";

#[test]
fn keys_of_conditions_count_like_other_keys() {
    let servers = start_cluster(3);
    let mut first = servers[0].connect("first: ");
    let moved = format!("-MOVED 12182 127.0.0.1:{}\r\n", servers[2].port());
    for (conditions, reply) in [
        ("NX {b}missing", &b"*1\r\n$-1\r\n"[..]),
        ("XX {b}missing", b"*-1\r\n"),
        ("NX foo", moved.as_bytes()),
        ("IFNE {b}missing value NX foo", CROSS_SLOT),
        ("NX {b}missing NX hello", CROSS_SLOT),
        ("XX hello", CROSS_SLOT),
    ] {
        println!("{conditions}");
        run(&mut first, "MULTI", OK);
        run(&mut first, "GET {b}exec", QUEUED);
        run(&mut first, &format!("EXEC {conditions}"), reply);
    }
}
