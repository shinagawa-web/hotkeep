use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{
    Connection, MISSING, OK, array, bulk, expect_list, on_connections, request, run, start_server,
};

const PATIENCE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_micros(200);
const ROUNDS: usize = 1000;
const ENDED: &[u8] = b"*-1\r\n";
const ENDED_IN_RESP3: &[u8] = b"_\r\n";
const UNBLOCKED: &[u8] = b"-UNBLOCKED client unblocked via CLIENT UNBLOCK\r\n";
const PONG: &[u8] = b"+PONG\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const YES: &[u8] = b":1\r\n";
const NO: &[u8] = b":0\r\n";
const NOT_AN_ID: &[u8] = b"-ERR value is not an integer or out of range\r\n";
const WRONG_REASON: &[u8] = b"-ERR CLIENT UNBLOCK reason should be TIMEOUT or ERROR\r\n";

fn line(text: &str) -> Vec<u8> {
    let words: Vec<_> = text.split(' ').map(str::as_bytes).collect();
    request(&words)
}

fn read_line(connection: &mut Connection) -> String {
    let mut line = String::new();
    while !line.ends_with("\r\n") {
        line.push(connection.receive_exactly(1)[0].into());
    }
    line
}

fn read_id(connection: &mut Connection) -> String {
    connection.send(&line("CLIENT ID"));
    read_line(connection).trim_matches([':', '\r', '\n']).into()
}

fn describe(connection: &mut Connection, id: &str) -> String {
    connection.send(&line(&format!("CLIENT LIST ID {id}")));
    let start = read_line(connection);
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn wait_until_blocked(connection: &mut Connection, id: &str) {
    let deadline = Instant::now() + PATIENCE;
    while !describe(connection, id).contains(" flags=b ") {
        assert!(Instant::now() < deadline, "the client {id} does not wait");
        sleep(PAUSE);
    }
}

fn block(waiting: &mut Connection, other: &mut Connection, id: &str, text: &str) {
    waiting.send(&line(text));
    wait_until_blocked(other, id);
}

fn with_two(exchanges: impl FnOnce(&mut Connection, &mut Connection, &str)) {
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        let id = read_id(waiting);
        exchanges(waiting, other, &id);
    });
}

fn use_resp3(connection: &mut Connection) {
    connection.send(&[line("HELLO 3"), line("PING")].concat());
    while read_line(connection).as_bytes() != PONG {}
}

fn check_replies(waiting: &mut Connection, other: &mut Connection, text: &str, ended: &[u8]) {
    let id = read_id(waiting);
    for (reason, reply) in [
        ("", ended),
        (" TIMEOUT", ended),
        (" ERROR", UNBLOCKED),
        (" timeout", ended),
        (" eRRor", UNBLOCKED),
    ] {
        block(waiting, other, &id, text);
        run(other, &format!("CLIENT UNBLOCK {id}{reason}"), YES);
        waiting.expect_reply(reply);
    }
}

fn check(text: &str) {
    with_two(|waiting, other, _| {
        check_replies(waiting, other, text, ENDED);
        use_resp3(waiting);
        check_replies(waiting, other, text, ENDED_IN_RESP3);
    });
}

#[test]
fn commands_that_wait_for_lists() {
    check("BLPOP unblock:list 0");
    check("BRPOP unblock:list unblock:list2 0");
    check("BLMOVE unblock:list unblock:to LEFT RIGHT 0");
    check("BRPOPLPUSH unblock:list unblock:to 0");
    check("BLMPOP 0 1 unblock:list LEFT");
}

#[test]
fn commands_that_wait_for_sorted_sets() {
    check("BZPOPMIN unblock:zset 0");
    check("BZPOPMAX unblock:zset 0");
    check("BZMPOP 0 1 unblock:zset MIN");
}

#[test]
fn commands_that_wait_for_streams() {
    with_two(|_, other, _| {
        run(other, "XGROUP CREATE unblock:stream group $ MKSTREAM", OK);
    });
    check("XREAD BLOCK 0 STREAMS unblock:stream $");
    check("XREADGROUP GROUP group one BLOCK 0 STREAMS unblock:stream >");
}

#[test]
fn a_client_that_waits_for_replicas() {
    with_two(|waiting, other, _| {
        check_replies(waiting, other, "WAIT 3 0", NO);
        check_replies(waiting, other, "WAIT 3 3600000", NO);
        use_resp3(waiting);
        check_replies(waiting, other, "WAIT 3 0", NO);
    });
}

#[test]
fn clients_that_do_not_wait() {
    with_two(|idle, other, id| {
        let own = read_id(other);
        for id in [id, &own, "0", "-1", "9223372036854775807"] {
            run(other, &format!("CLIENT UNBLOCK {id}"), NO);
            run(other, &format!("CLIENT UNBLOCK {id} ERROR"), NO);
        }
        block(idle, other, id, "BLPOP unblock:served 0");
        run(other, "RPUSH unblock:served value", YES);
        idle.expect_reply(&array(&["unblock:served", "value"]));
        run(other, &format!("CLIENT UNBLOCK {id} ERROR"), NO);
        run(idle, "WAIT 3 1", NO);
        run(other, &format!("CLIENT UNBLOCK {id} ERROR"), NO);
        run(idle, "PING", PONG);
    });
}

#[test]
fn wrong_words() {
    let count: &[u8] = b"-ERR wrong number of arguments for 'client|unblock' command\r\n";
    with_two(|waiting, other, id| {
        block(waiting, other, id, "BLPOP unblock:words 0");
        run(other, "CLIENT UNBLOCK", count);
        for word in ["abc", "1.5", "+1", "01", "", "9223372036854775808"] {
            run(other, &format!("CLIENT UNBLOCK {word}"), NOT_AN_ID);
            run(other, &format!("CLIENT UNBLOCK {word} ERROR"), NOT_AN_ID);
            run(other, &format!("CLIENT UNBLOCK {word} no"), WRONG_REASON);
        }
        run(other, &format!("CLIENT UNBLOCK {id} no"), WRONG_REASON);
        run(other, &format!("CLIENT UNBLOCK {id} "), WRONG_REASON);
        wait_until_blocked(other, id);
        run(other, &format!("client unblock {id} ERROR more"), YES);
        waiting.expect_reply(ENDED);
    });
}

#[test]
fn only_the_first_of_two_ends_the_command() {
    with_two(|waiting, other, id| {
        for text in ["BLPOP unblock:twice 0", "WAIT 3 0"] {
            block(waiting, other, id, text);
            let error = line(&format!("CLIENT UNBLOCK {id} ERROR"));
            let time = line(&format!("CLIENT UNBLOCK {id}"));
            other.send(&[error, time].concat());
            other.expect_reply(b":1\r\n:0\r\n");
            waiting.expect_reply(UNBLOCKED);
        }
    });
}

#[test]
fn a_pipeline_goes_on() {
    with_two(|waiting, other, id| {
        let lines = [
            "SET unblock:pipeline 1",
            "BLPOP unblock:none 0",
            "INCR unblock:pipeline",
            "WAIT 3 0",
            "GET unblock:pipeline",
        ];
        waiting.send(&lines.map(line).concat());
        waiting.expect_reply(OK);
        wait_until_blocked(other, id);
        run(other, "GET unblock:pipeline", &bulk(b"1"));
        run(other, &format!("CLIENT UNBLOCK {id} ERROR"), YES);
        waiting.expect_reply(UNBLOCKED);
        waiting.expect_reply(b":2\r\n");
        wait_until_blocked(other, id);
        run(other, &format!("CLIENT UNBLOCK {id} TIMEOUT"), YES);
        waiting.expect_reply(NO);
        waiting.expect_reply(&bulk(b"2"));
    });
}

#[test]
fn a_transaction_that_also_pushes() {
    with_two(|waiting, other, id| {
        block(waiting, other, id, "BLPOP unblock:multi 0");
        run(other, "MULTI", OK);
        run(other, "RPUSH unblock:multi a", QUEUED);
        run(other, &format!("CLIENT UNBLOCK {id} ERROR"), QUEUED);
        run(other, "EXEC", b"*2\r\n:1\r\n:1\r\n");
        waiting.expect_reply(UNBLOCKED);
        expect_list(other, b"unblock:multi", &["a"]);
    });
}

#[test]
fn the_next_client_gets_the_value() {
    on_connections(3, |connections| {
        let [first, second, other] = connections else {
            unreachable!()
        };
        let ids = [read_id(first), read_id(second)];
        block(first, other, &ids[0], "BLPOP unblock:next 0");
        block(second, other, &ids[1], "BLPOP unblock:next 0");
        let unblock = line(&format!("CLIENT UNBLOCK {}", ids[0]));
        other.send(&[unblock, line("RPUSH unblock:next a")].concat());
        other.expect_reply(b":1\r\n:1\r\n");
        first.expect_reply(ENDED);
        second.expect_reply(&array(&["unblock:next", "a"]));
    });
}

#[test]
fn a_client_that_a_pause_holds() {
    let server = start_server();
    let [mut held, mut other] = ["held: ", "other: "].map(|name| server.connect(name));
    let id = read_id(&mut held);
    run(&mut other, "CLIENT PAUSE 3600000 WRITE", OK);
    block(&mut held, &mut other, &id, "SET key value");
    for reason in ["", " TIMEOUT", " ERROR"] {
        run(&mut other, &format!("CLIENT UNBLOCK {id}{reason}"), NO);
    }
    run(&mut other, "GET key", MISSING);
    run(&mut other, "CLIENT UNPAUSE", OK);
    held.expect_reply(OK);
    run(&mut other, "GET key", &bulk(b"value"));
}

#[test]
fn clients_of_all_cores() {
    on_connections(33, |connections| {
        let (other, waiting) = connections.split_first_mut().unwrap();
        let ids: Vec<_> = waiting.iter_mut().map(read_id).collect();
        for (client, id) in waiting.iter_mut().zip(&ids) {
            block(client, other, id, "BLPOP unblock:cores 0");
        }
        for (client, id) in waiting.iter_mut().zip(&ids) {
            run(other, &format!("CLIENT UNBLOCK {id} ERROR"), YES);
            client.expect_reply(UNBLOCKED);
        }
        run(other, "RPUSH unblock:cores a", YES);
        run(other, "LPOP unblock:cores", &bulk(b"a"));
    });
}

#[test]
fn no_value_is_lost_when_a_push_comes_at_the_same_moment() {
    on_connections(3, |connections| {
        let [waiting, pushing, other] = connections else {
            unreachable!()
        };
        let id = read_id(waiting);
        let unblock = line(&format!("CLIENT UNBLOCK {id} ERROR"));
        for round in 0..ROUNDS {
            block(waiting, other, &id, "BLPOP unblock:race 0");
            let value = round.to_string();
            let push = line(&format!("RPUSH unblock:race {value}"));
            if round % 2 == 0 {
                pushing.send(&push);
                other.send(&unblock);
            } else {
                other.send(&unblock);
                pushing.send(&push);
            }
            pushing.expect_reply(YES);
            let (reply, rest) = match &*read_line(other) {
                ":1\r\n" => (UNBLOCKED.to_vec(), bulk(value.as_bytes())),
                ":0\r\n" => (array(&["unblock:race", &value]), MISSING.to_vec()),
                other => panic!("CLIENT UNBLOCK replied {other:?}"),
            };
            waiting.expect_reply(&reply);
            run(other, "LPOP unblock:race", &rest);
        }
    });
}
