use support::{bulk, exchange, request, run, start_cluster};

const LIBRARY: &[u8] = b"#!lua name=one
local function write(keys, values) return redis.call('SET', values[1], 'value') end
redis.register_function{function_name='reads', callback=write, flags={'no-writes'}}
redis.register_function('writes', write)";

#[test]
fn a_write_is_refused_before_the_other_slot() {
    let servers = start_cluster(1);
    let mut connection = servers[0].connect("functions: ");
    exchange(
        &mut connection,
        &request(&[b"FUNCTION", b"LOAD", LIBRARY]),
        &bulk(b"one"),
    );
    run(
        &mut connection,
        "FCALL reads 1 bar b",
        b"-ERR Write commands are not allowed from read-only scripts. script: on @user_function:2.\r\n",
    );
    run(
        &mut connection,
        "FCALL writes 1 bar b",
        b"-ERR Script attempted to access keys that do not hash to the same slot script: on @user_function:2.\r\n",
    );
}
