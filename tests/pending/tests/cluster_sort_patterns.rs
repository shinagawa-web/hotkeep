use support::{OK, bulk, run, start_cluster};

const BY_REFUSED: &[u8] = b"-ERR BY option of SORT denied in Cluster mode when keys formed by the pattern may be in different slots.\r\n";
const GET_REFUSED: &[u8] = b"-ERR GET option of SORT denied in Cluster mode when keys formed by the pattern may be in different slots.\r\n";
const SYNTAX: &[u8] = b"-ERR syntax error\r\n";
const NO_NUMBER: &[u8] = b"-ERR value is not an integer or out of range\r\n";

#[test]
fn the_first_error_of_the_options_of_sort_is_answered() {
    let servers = start_cluster(1);
    let mut connection = servers[0].connect("sort: ");
    for (line, reply) in [
        ("SORT {b}k BY a* BY text", BY_REFUSED),
        ("SORT {b}k BY text BY a*", BY_REFUSED),
        ("SORT {b}k GET a* BY b*", GET_REFUSED),
        ("SORT {b}k BY a* GET b*", BY_REFUSED),
        ("SORT {b}k BY a* wrong", BY_REFUSED),
        ("SORT {b}k wrong BY a*", SYNTAX),
        ("SORT {b}k GET a* LIMIT x y", GET_REFUSED),
        ("SORT {b}k LIMIT x y GET a*", NO_NUMBER),
        ("SORT_RO {b}k BY a* STORE {b}l", BY_REFUSED),
        ("SORT_RO {b}k STORE {b}l BY a*", SYNTAX),
    ] {
        run(&mut connection, line, reply);
    }
}

#[test]
fn patterns_that_stay_in_the_slot_are_used() {
    let servers = start_cluster(1);
    let mut connection = servers[0].connect("sort: ");
    run(&mut connection, "RPUSH {b}k 1 2", b":2\r\n");
    run(&mut connection, "MSET {b}1 9 {b}2 8", OK);
    let sorted = [b"*2\r\n".to_vec(), bulk(b"8"), bulk(b"9")].concat();
    run(&mut connection, "SORT {b}k BY {b}* GET {b}*", &sorted);
}
