use support::{MISSING, bulk, run, start_cluster};

const GET_REFUSED: &[u8] = b"-ERR GET option of SORT denied in Cluster mode when keys formed by the pattern may be in different slots.\r\n";

#[test]
fn a_pattern_without_a_star_must_name_a_key_of_the_slot() {
    let servers = start_cluster(1);
    let mut connection = servers[0].connect("sort: ");
    run(&mut connection, "RPUSH {b}k 1", b":1\r\n");
    for pattern in ["text", "{c}x", "#x", "{}{b}"] {
        run(
            &mut connection,
            &format!("SORT {{b}}k GET {pattern}"),
            GET_REFUSED,
        );
    }
    let missing = [b"*1\r\n", MISSING].concat();
    for pattern in ["b", "{b}x", "x{b}y"] {
        run(
            &mut connection,
            &format!("SORT {{b}}k GET {pattern}"),
            &missing,
        );
    }
    let one = [b"*1\r\n".to_vec(), bulk(b"1")].concat();
    run(&mut connection, "SORT {b}k BY text GET #", &one);
}
