use support::{OwnServer, run, start_cluster};

fn refusal(word: &str, slot: &str, other: &OwnServer) -> Vec<u8> {
    format!("-{word} {slot} 127.0.0.1:{}\r\n", other.port()).into_bytes()
}

#[test]
fn a_subscribed_client_is_told_the_owner_of_a_slot() {
    let servers = start_cluster(2);
    let moved = refusal("MOVED", "12182", &servers[1]);
    let mut connection = servers[0].connect("subscribed: ");
    let confirmed = b"*3\r\n$9\r\nsubscribe\r\n$1\r\na\r\n:1\r\n";
    run(&mut connection, "SUBSCRIBE a", confirmed);
    run(&mut connection, "GET foo", &moved);
    let refused = b"-ERR Can't execute 'get': only (P|S)SUBSCRIBE / (P|S)UNSUBSCRIBE / \
        PING / QUIT / RESET are allowed in this context\r\n";
    run(&mut connection, "GET bar", refused);
}
