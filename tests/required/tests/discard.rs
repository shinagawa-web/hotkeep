use support::{MISSING, OK, exchange, on_connections, request, run};

type Step<'a> = (&'a str, &'a [u8]);

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const NO_MULTI: &[u8] = b"-ERR DISCARD without MULTI\r\n";
const EXEC_NO_MULTI: &[u8] = b"-ERR EXEC without MULTI\r\n";
const NESTED: &[u8] = b"-ERR Command 'multi' not allowed inside a transaction\r\n";
const DISCARD_COUNT: &[u8] = b"-ERR wrong number of arguments for 'discard' command\r\n";
const GET_COUNT: &[u8] = b"-ERR wrong number of arguments for 'get' command\r\n";
const UNKNOWN: &[u8] = b"-ERR unknown command 'NOPE', with args beginning with: 'one' \r\n";

fn command(line: &str) -> Vec<u8> {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    request(&words)
}

fn check(steps: &[Step]) {
    on_connections(2, |connections| {
        for (line, reply) in steps {
            run(&mut connections[0], line, reply);
        }
        let requests: Vec<_> = steps.iter().map(|(line, _)| command(line)).collect();
        let replies: Vec<_> = steps.iter().map(|(_, reply)| *reply).collect();
        exchange(&mut connections[1], &requests.concat(), &replies.concat());
    });
}

fn check_after_error(key: &str, wrong: &str, error: &[u8]) {
    let set_inside = format!("SET {key} inside");
    let get_after = format!("GET {key}");
    for position in 1..=3 {
        let mut steps = vec![
            ("MULTI", OK),
            (set_inside.as_str(), QUEUED),
            ("PING", QUEUED),
            ("DISCARD", OK),
            (get_after.as_str(), MISSING),
            ("EXEC", EXEC_NO_MULTI),
            ("MULTI", OK),
            ("PING", QUEUED),
            ("EXEC", b"*1\r\n+PONG\r\n"),
        ];
        steps.insert(position, (wrong, error));
        check(&steps);
    }
}

#[test]
fn queued_commands_change_nothing() {
    check(&[
        ("SET nothing before", OK),
        ("RPUSH nothing-list one", b":1\r\n"),
        ("MULTI", OK),
        ("SET nothing inside", QUEUED),
        ("DEL nothing", QUEUED),
        ("RPUSH nothing-list two", QUEUED),
        ("SET nothing-new value", QUEUED),
        ("EXPIRE nothing 100", QUEUED),
        ("DISCARD", OK),
        ("GET nothing", b"$6\r\nbefore\r\n"),
        ("TTL nothing", b":-1\r\n"),
        ("LRANGE nothing-list 0 -1", b"*1\r\n$3\r\none\r\n"),
        ("GET nothing-new", MISSING),
        ("DEL nothing-list", b":1\r\n"),
    ]);
}

#[test]
fn works_on_afterwards() {
    check(&[
        ("MULTI", OK),
        ("SET afterwards inside", QUEUED),
        ("DISCARD", OK),
        ("EXEC", EXEC_NO_MULTI),
        ("SET afterwards 1", OK),
        ("MULTI", OK),
        ("INCR afterwards", QUEUED),
        ("EXEC", b"*1\r\n:2\r\n"),
        ("MULTI", OK),
        ("INCR afterwards", QUEUED),
        ("DISCARD", OK),
        ("GET afterwards", b"$1\r\n2\r\n"),
    ]);
}

#[test]
fn empty() {
    check(&[
        ("MULTI", OK),
        ("DISCARD", OK),
        ("MULTI", OK),
        ("DISCARD", OK),
        ("PING", b"+PONG\r\n"),
    ]);
}

#[test]
fn after_a_command_that_failed_to_queue() {
    check_after_error("unknown", "NOPE one", UNKNOWN);
    check_after_error("wrong-count", "GET", GET_COUNT);
    check_after_error("nested", "MULTI", NESTED);
}

#[test]
fn outside_of_multi() {
    check(&[
        ("DISCARD", NO_MULTI),
        ("DISCARD", NO_MULTI),
        ("SET outside value", OK),
        ("DISCARD", NO_MULTI),
        ("GET outside", b"$5\r\nvalue\r\n"),
        ("MULTI", OK),
        ("PING", QUEUED),
        ("EXEC", b"*1\r\n+PONG\r\n"),
        ("DISCARD", NO_MULTI),
        ("MULTI", OK),
        ("DISCARD", OK),
        ("DISCARD", NO_MULTI),
    ]);
}

#[test]
fn with_arguments_outside_of_multi() {
    check(&[
        ("DISCARD one", DISCARD_COUNT),
        ("DISCARD one two", DISCARD_COUNT),
        ("PING", b"+PONG\r\n"),
        ("MULTI", OK),
        ("PING", QUEUED),
        ("EXEC", b"*1\r\n+PONG\r\n"),
    ]);
}

#[test]
fn with_arguments_leaves_the_transaction_open() {
    check(&[
        ("MULTI", OK),
        ("SET open inside", QUEUED),
        ("DISCARD one", DISCARD_COUNT),
        ("SET open again", QUEUED),
        ("EXEC", ABORTED),
        ("GET open", MISSING),
        ("EXEC", EXEC_NO_MULTI),
    ]);
    check_after_error("arguments", "DISCARD one", DISCARD_COUNT);
}

#[test]
fn lower_and_mixed_case() {
    check(&[
        ("multi", OK),
        ("set letters inside", QUEUED),
        ("discard", OK),
        ("discard", NO_MULTI),
        ("discard one", DISCARD_COUNT),
        ("MULTI", OK),
        ("DiScArD", OK),
        ("GET letters", MISSING),
    ]);
}

#[test]
fn others_see_nothing() {
    on_connections(2, |connections| {
        let [inside, outside] = connections else {
            unreachable!()
        };
        run(inside, "MULTI", OK);
        run(inside, "SET others inside", QUEUED);
        run(outside, "GET others", MISSING);
        run(outside, "DISCARD", NO_MULTI);
        run(outside, "SET others outside", OK);
        run(inside, "DISCARD", OK);
        run(outside, "GET others", b"$7\r\noutside\r\n");
        run(inside, "GET others", b"$7\r\noutside\r\n");
    });
}
