use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, array, bulk, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(10);
const LIBRARY: &str = "#!lua name=lib\n\
    server.register_function('Spin', function() while true do end end)\n\
    server.register_function{function_name = 'reads', flags = {'no-writes'}, \
    callback = function() while true do end end}";
const KILLED: &str = "-ERR Script killed by user with FUNCTION KILL.";

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap()
}

fn wait_until_busy(connection: &mut Connection) {
    let deadline = Instant::now() + LIMIT;
    loop {
        connection.send(&request(&[b"PING"]));
        if receive_line(connection).starts_with("-BUSY ") {
            return;
        }
        assert!(Instant::now() < deadline, "the function does not run");
        sleep(PAUSE);
    }
}

fn expect_running(connection: &mut Connection, name: &str, command: &[&str]) {
    let start = [
        b"*4\r\n$14\r\nrunning_script\r\n*6\r\n$4\r\nname\r\n",
        &bulk(name.as_bytes())[..],
        b"$7\r\ncommand\r\n",
        &array(command),
        b"$11\r\nduration_ms\r\n:",
    ];
    run(connection, "FUNCTION STATS", &start.concat());
    receive_line(connection);
    let rest = "*2\r\n$3\r\nLUA\r\n*4\r\n$15\r\nlibraries_count\r\n:1\r\n\
        $15\r\nfunctions_count\r\n:2\r\n";
    connection.expect_reply(&[&bulk(b"engines"), rest.as_bytes()].concat());
    run(connection, "FUNCTION KILL", OK);
}

#[test]
fn a_running_function_has_the_name_it_was_registered_with() {
    let server = start_server();
    let mut runner = server.connect("runner: ");
    let other = &mut server.connect("other: ");
    run(other, "CONFIG SET busy-reply-threshold 20", OK);
    other.send(&request(&[b"FUNCTION", b"LOAD", LIBRARY.as_bytes()]));
    other.expect_reply(&bulk(b"lib"));
    for (name, command) in [
        ("Spin", &["FCALL", "spin", "1", "Key", "Value"][..]),
        ("Spin", &["FCALL", "SPIN", "0"]),
        ("Spin", &["FCALL", "Spin", "0"]),
        ("reads", &["FCALL_RO", "Reads", "0"]),
    ] {
        let words: Vec<_> = command.iter().map(|word| word.as_bytes()).collect();
        runner.send(&request(&words));
        wait_until_busy(other);
        expect_running(other, name, command);
        let line = receive_line(&mut runner);
        assert!(line.starts_with(KILLED), "{line}");
    }
    run(&mut runner, "MULTI", OK);
    run(&mut runner, "FCALL sPIN 0", b"+QUEUED\r\n");
    runner.send(&request(&[b"EXEC"]));
    wait_until_busy(other);
    expect_running(other, "Spin", &["FCALL", "sPIN", "0"]);
    runner.expect_reply(b"*1\r\n");
    let line = receive_line(&mut runner);
    assert!(line.starts_with(KILLED), "{line}");
}
