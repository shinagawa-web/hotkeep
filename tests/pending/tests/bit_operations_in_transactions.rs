use support::{OK, check};

const QUEUED: &[u8] = b"+QUEUED\r\n";

#[test]
fn bitop_works_inside_multi() {
    check(&[
        ("SET {bitop}one abc", OK),
        ("SET {bitop}two abd", OK),
        ("MULTI", OK),
        ("BITOP AND {bitop}both {bitop}one {bitop}two", QUEUED),
        ("GET {bitop}both", QUEUED),
        ("BITOP NOT {bitop}none {bitop}missing", QUEUED),
        ("EXEC", b"*3\r\n:3\r\n$3\r\nab`\r\n:0\r\n"),
    ]);
}
