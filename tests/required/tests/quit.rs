use support::{MISSING, OK, bulk, exchange, get, on_connection, request, set, until_closed};

const QUIT: &[u8] = b"*1\r\n$4\r\nQUIT\r\n";

fn check(request: &[u8]) {
    until_closed(|connection| exchange(connection, request, OK));
}

#[test]
fn answered_and_closed() {
    check(QUIT);
}

#[test]
fn arguments() {
    check(&request(&[b"QUIT", b"one"]));
    check(&request(&[b"QUIT", b"one", b"two"]));
}

#[test]
fn lower_and_mixed_case() {
    check(&request(&[b"quit"]));
    check(&request(&[b"QuIt"]));
}

#[test]
fn inline() {
    check(b"QUIT\r\n");
    check(b"quit\n");
    check(b"QuIt one two\r\n");
}

#[test]
fn after_other_commands() {
    until_closed(|connection| {
        set(connection, b"after", b"value");
        get(connection, b"after", b"$5\r\nvalue\r\n");
        exchange(connection, QUIT, OK);
    });
}

#[test]
fn requests_after_it_are_not_carried_out() {
    on_connection(|connection| set(connection, b"deleted-after", b"value"));
    let requests = [
        QUIT,
        &request(&[b"SET", b"set-after", b"value"]),
        &request(&[b"DEL", b"deleted-after"]),
        &request(&[b"PING"]),
        QUIT,
    ];
    check(&requests.concat());
    check(b"QUIT\r\nSET set-after value\r\nDEL deleted-after\r\nPING\r\nQUIT\r\n");
    on_connection(|connection| {
        get(connection, b"set-after", MISSING);
        get(connection, b"deleted-after", b"$5\r\nvalue\r\n");
    });
}

#[test]
fn broken_and_cut_requests_after_it_are_not_answered() {
    check(&[QUIT, b"*x\r\n"].concat());
    check(&[QUIT, b"PING 'a\r\n"].concat());
    check(&[QUIT, b"*1\r\n$4\r\nPI"].concat());
}

#[test]
fn earlier_requests_in_the_same_write() {
    let requests = [
        &request(&[b"SET", b"earlier", b"value"]),
        &request(&[b"GET", b"earlier"]),
        &request(&[b"GET"]),
        b"PING\r\n".as_slice(),
        QUIT,
    ];
    let replies = b"+OK\r\n\
        $5\r\nvalue\r\n\
        -ERR wrong number of arguments for 'get' command\r\n\
        +PONG\r\n\
        +OK\r\n";
    until_closed(|connection| exchange(connection, &requests.concat(), replies));
    on_connection(|connection| get(connection, b"earlier", b"$5\r\nvalue\r\n"));
}

#[test]
fn large_replies_before_it_arrive_in_full() {
    let value: Vec<u8> = (0..=250).cycle().take(1024 * 1024).collect();
    let requests = [request(&[b"GET", b"large"]).repeat(4), QUIT.to_vec()];
    let replies = [bulk(&value).repeat(4), OK.to_vec()];
    until_closed(|connection| {
        set(connection, b"large", &value);
        exchange(connection, &requests.concat(), &replies.concat());
    });
}

#[test]
fn other_connections_go_on() {
    on_connection(|other| {
        set(other, b"other", b"value");
        other.send(b"*2\r\n$3\r\nGET\r\n$5\r\not");
        check(QUIT);
        exchange(other, b"her\r\n", b"$5\r\nvalue\r\n");
    });
}

#[test]
fn new_connections_work() {
    for _ in 0..20 {
        check(QUIT);
    }
    on_connection(|connection| exchange(connection, &request(&[b"PING"]), b"+PONG\r\n"));
}
