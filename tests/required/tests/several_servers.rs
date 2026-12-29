use support::{MISSING, OK, get, run, set, start_server, start_server_with};

const PONG: &[u8] = b"+PONG\r\n";

#[test]
fn servers_have_separate_data() {
    let servers = [start_server(), start_server()];
    let [mut first, mut second] = servers.each_ref().map(|server| server.connect(""));
    set(&mut first, b"key", b"one");
    get(&mut second, b"key", MISSING);
    set(&mut second, b"key", b"two");
    get(&mut first, b"key", b"$3\r\none\r\n");
}

#[test]
fn a_killed_server_does_not_answer_while_the_other_does() {
    let servers = [start_server(), start_server()];
    let [mut first, mut second] = servers.each_ref().map(|server| server.connect(""));
    run(&mut first, "PING", PONG);
    servers[0].kill();
    assert!(!first.is_answered());
    run(&mut second, "PING", PONG);
    run(&mut servers[1].connect("new: "), "PING", PONG);
}

#[test]
fn a_server_started_again_is_empty() {
    let server = start_server();
    set(&mut server.connect("before: "), b"key", b"value");
    server.kill();
    server.start_again();
    let mut connection = server.connect("after: ");
    get(&mut connection, b"key", MISSING);
    run(&mut connection, "DBSIZE", b":0\r\n");
}

#[test]
fn a_paused_server_answers_after_it_goes_on() {
    let servers = [start_server(), start_server()];
    let [mut first, mut second] = servers.each_ref().map(|server| server.connect(""));
    servers[0].pause();
    first.send(b"*1\r\n$4\r\nPING\r\n");
    first.expect_nothing_more();
    run(&mut second, "PING", PONG);
    servers[0].go_on();
    first.expect_reply(PONG);
}

#[test]
fn a_server_has_its_own_password() {
    let locked = start_server_with(&[], &[("PASSWORD", "secret")]);
    let open = start_server();
    run(&mut open.connect("open: "), "PING", PONG);
    for _ in 0..2 {
        let mut connection = locked.connect("locked: ");
        run(&mut connection, "AUTH secret", OK);
        run(&mut connection, "PING", PONG);
        locked.start_again();
    }
}
