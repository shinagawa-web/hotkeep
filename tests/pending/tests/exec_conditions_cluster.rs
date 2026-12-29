use support::{OK, run, start_cluster};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const RUN: &[u8] = b"*1\r\n$-1\r\n";
const NOT_RUN: &[u8] = b"*-1\r\n";
const CROSS_SLOT: &[u8] = b"-CROSSSLOT Keys in request don't hash to the same slot\r\n";
const BAD_CONDITION: &[u8] =
    b"-EXECABORT Transaction discarded because of: invalid check condition syntax\r\n";

#[test]
fn keys_of_conditions_count_like_other_keys() {
    let servers = start_cluster(3);
    let mut first = servers[0].connect("first: ");
    let mut other = servers[0].connect("other: ");
    let moved = format!("-MOVED 12182 127.0.0.1:{}\r\n", servers[2].port());
    let moved = moved.as_bytes();
    for (queued, conditions, reply, reply_after_a_change) in [
        ("GET {b}x", "NX {b}missing", RUN, NOT_RUN),
        ("GET {b}x", "XX {b}missing", NOT_RUN, NOT_RUN),
        ("GET {b}x", "NX hello", CROSS_SLOT, NOT_RUN),
        ("GET {b}x", "NX foo", CROSS_SLOT, moved),
        ("GET {b}x", "NX {b}missing NX foo", CROSS_SLOT, CROSS_SLOT),
        ("GET {b}x", "NX foo WRONG", BAD_CONDITION, NOT_RUN),
        ("PING", "NX foo", moved, moved),
        ("PING", "NX {b}missing NX hello", CROSS_SLOT, CROSS_SLOT),
    ] {
        for (is_changed, reply) in [(false, reply), (true, reply_after_a_change)] {
            println!("{queued}, {conditions}, changed: {is_changed}");
            run(&mut first, "WATCH {b}watched", OK);
            if is_changed {
                run(&mut other, "SET {b}watched value", OK);
            }
            run(&mut first, "MULTI", OK);
            run(&mut first, queued, QUEUED);
            run(&mut first, &format!("EXEC {conditions}"), reply);
        }
    }
    run(&mut first, "MULTI", OK);
    run(&mut first, "GET {b}x", QUEUED);
    run(&mut first, "GET {hello}x", QUEUED);
    run(&mut first, "EXEC WRONG", CROSS_SLOT);
}
