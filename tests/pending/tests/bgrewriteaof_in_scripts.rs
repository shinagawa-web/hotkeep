use support::check;

#[test]
fn scripts_can_not_start_it() {
    check(&[
        (
            "EVAL return{redis.pcall('BGREWRITEAOF')} 0",
            b"*1\r\n-ERR This Valkey command is not allowed from script\r\n",
        ),
        (
            "EVAL return{redis.pcall('BGREWRITEAOF','x')} 0",
            b"*1\r\n-ERR Wrong number of args calling command from script\r\n",
        ),
    ]);
}
