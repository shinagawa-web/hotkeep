use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, bulk, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let end = b"the end of the reply";
    let echo = bulk(end);
    connection.send(&[request(&words), request(&[b"ECHO", end])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(&echo) {
        reply.extend(connection.receive_exactly(1));
    }
    reply.truncate(reply.len() - echo.len());
    String::from_utf8(reply).unwrap()
}

#[test]
fn a_waiting_command_that_is_refused_counts_as_rejected() {
    let server = start_server();
    let mut connection = server.connect("default: ");
    run(&mut connection, "ACL SETUSER alice on nopass +@all ~*", OK);
    let mut alice = server.connect("alice: ");
    run(&mut alice, "AUTH alice any", OK);
    alice.send(&request(&[b"BLPOP", b"list", b"0"]));
    let deadline = Instant::now() + LIMIT;
    while !ask(&mut connection, "INFO clients").contains("blocked_clients:1") {
        assert!(Instant::now() < deadline, "the command does not wait");
        sleep(PAUSE);
    }
    run(&mut connection, "ACL SETUSER alice resetkeys", OK);
    run(&mut connection, "RPUSH list a", b":1\r\n");
    alice.expect_reply(b"-NOPERM No permissions to access a key\r\n");
    let calls = ask(&mut connection, "INFO commandstats");
    let line = calls
        .lines()
        .find(|line| line.starts_with("cmdstat_blpop:"));
    let line = line.unwrap();
    assert!(line.contains("calls=0,"), "{line}");
    assert!(line.contains("rejected_calls=1,failed_calls=0"), "{line}");
    run(&mut connection, "LLEN list", b":1\r\n");
}

#[test]
fn acl_cat_with_too_many_words() {
    let server = start_server();
    let mut connection = server.connect("");
    let error =
        b"-ERR unknown subcommand or wrong number of arguments for 'CAT'. Try ACL HELP.\r\n";
    run(&mut connection, "ACL CAT read write", error);
}

#[test]
fn a_pattern_without_its_sign() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "ACL SETUSER alice on nopass %RW +@all", OK);
    run(&mut connection, "ACL SETUSER bob on nopass %RW~ +@all", OK);
    let question = request(&[b"ACL", b"DRYRUN", b"alice", b"GET", b""]);
    connection.send(&question);
    connection.expect_reply(OK);
    let refused = ask(&mut connection, "ACL DRYRUN alice GET x");
    assert!(
        refused.contains("has no permissions to access the 'x' key"),
        "{refused}"
    );
    let alice = ask(&mut connection, "ACL GETUSER alice");
    assert_eq!(alice, ask(&mut connection, "ACL GETUSER bob"));
    run(&mut connection, "ACL SETUSER carol on nopass %R +@all", OK);
    let carol = ask(&mut connection, "ACL GETUSER carol");
    assert!(carol.contains("%R~\r\n"), "{carol}");
    for rule in ["%", "%~", "%~a", "%X~a", "%RX"] {
        let error = format!("-ERR Error in ACL SETUSER modifier '{rule}': Syntax error\r\n");
        run(
            &mut connection,
            &format!("ACL SETUSER dave {rule}"),
            error.as_bytes(),
        );
    }
}

#[test]
fn info_shows_the_memory_that_does_not_count() {
    let server = start_server();
    let mut connection = server.connect("");
    let info = ask(&mut connection, "INFO memory");
    let find = |name: &str| {
        let value = info.lines().find_map(|line| line.strip_prefix(name));
        value.unwrap().parse::<usize>().unwrap()
    };
    assert!(find("mem_not_counted_for_evict:") <= find("used_memory:"));
}
