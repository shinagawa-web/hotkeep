use support::check;

const REFUSED: &[u8] =
    b"-ERR The NOACK option is only supported by XREADGROUP. You called XREAD instead.\r\n";

#[test]
fn xread_refuses_noack() {
    check(&[
        ("XREAD NOACK STREAMS noack:a 0", REFUSED),
        ("XREAD COUNT 1 noack STREAMS noack:a 0", REFUSED),
        ("XREAD BLOCK 1 NOACK STREAMS noack:a $", REFUSED),
        ("XREAD NOACK COUNT x STREAMS noack:a 0", REFUSED),
        ("XREAD COUNT 1 NOACK", REFUSED),
        (
            "XREAD COUNT x NOACK STREAMS noack:a 0",
            b"-ERR value is not an integer or out of range\r\n",
        ),
    ]);
}
