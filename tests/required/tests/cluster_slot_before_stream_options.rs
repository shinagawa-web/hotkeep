use support::{OwnServer, run, start_cluster};

fn refusal(word: &str, slot: &str, other: &OwnServer) -> Vec<u8> {
    format!("-{word} {slot} 127.0.0.1:{}\r\n", other.port()).into_bytes()
}

#[test]
fn the_slot_of_a_stream_is_checked_before_the_options() {
    let servers = start_cluster(2);
    let moved = refusal("MOVED", "12182", &servers[1]);
    let mut connection = servers[0].connect("streams: ");
    for line in [
        "XREAD COUNT text STREAMS foo 0",
        "XREAD BLOCK -1 STREAMS foo 0",
        "XREAD NOACK STREAMS foo 0",
        "XREADGROUP GROUP a b COUNT text STREAMS foo 0",
    ] {
        run(&mut connection, line, &moved);
    }
    run(
        &mut connection,
        "XREAD TEXT 1 STREAMS foo 0",
        b"-ERR syntax error\r\n",
    );
    let error = b"-ERR value is not an integer or out of range\r\n";
    run(&mut connection, "XREAD COUNT text STREAMS bar 0", error);
    run(
        &mut connection,
        "XREAD COUNT text STREAMS foo {foo}2 0",
        error,
    );
}
