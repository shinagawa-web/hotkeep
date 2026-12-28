use std::thread::sleep;
use std::time::Duration;
use support::{
    Connection, MISSING, OK, array, bulk, exchange, expect_list, get, on_connection,
    on_connections, request, run, then_disconnect,
};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const ABORTED: &[u8] = b"*-1\r\n";
const NOTHING: &[&str] = &[];
const WAITING: usize = 200;

fn line(text: &str) -> Vec<u8> {
    let words: Vec<_> = text.split(' ').map(str::as_bytes).collect();
    request(&words)
}

fn wait(connection: &mut Connection, text: &str) {
    connection.send(&line(text));
    connection.expect_nothing_more();
}

fn queue(connection: &mut Connection, lines: &[&str]) {
    run(connection, "MULTI", OK);
    for line in lines {
        run(connection, line, QUEUED);
    }
}

fn with_two(exchanges: impl FnOnce(&mut Connection, &mut Connection)) {
    on_connections(2, |connections| {
        let [waiting, other] = connections else {
            unreachable!()
        };
        exchanges(waiting, other);
    });
}

fn with_three(exchanges: impl FnOnce(&mut Connection, &mut Connection, &mut Connection)) {
    on_connections(3, |connections| {
        let [first, second, other] = connections else {
            unreachable!()
        };
        exchanges(first, second, other);
    });
}

#[test]
fn a_renamed_or_copied_list_wakes() {
    with_three(|first, second, other| {
        run(other, "RPUSH old a b", b":2\r\n");
        wait(first, "BLPOP renamed 0");
        wait(second, "BLPOP copied 0");
        run(other, "COPY old copied", b":1\r\n");
        second.expect_reply(&array(&["copied", "a"]));
        run(other, "RENAME old renamed", OK);
        first.expect_reply(&array(&["renamed", "a"]));
        expect_list(other, b"copied", &["b"]);
        expect_list(other, b"renamed", &["b"]);
    });
}

#[test]
fn a_list_from_another_database_wakes() {
    with_three(|first, second, other| {
        run(first, "SELECT 1", OK);
        run(second, "SELECT 1", OK);
        run(other, "RPUSH moved a b", b":2\r\n");
        run(other, "RPUSH original c d", b":2\r\n");
        wait(first, "BLPOP moved 0");
        wait(second, "BLMOVE copy taken LEFT LEFT 0");
        run(other, "MOVE moved 1", b":1\r\n");
        first.expect_reply(&array(&["moved", "a"]));
        run(other, "COPY original copy DB 1", b":1\r\n");
        second.expect_reply(&bulk(b"c"));
        expect_list(other, b"original", &["c", "d"]);
        expect_list(first, b"moved", &["b"]);
        expect_list(first, b"copy", &["d"]);
        expect_list(first, b"taken", &["c"]);
    });
}

#[test]
fn swapped_databases_wake() {
    with_three(|first, second, other| {
        run(first, "SELECT 2", OK);
        run(second, "SELECT 3", OK);
        run(other, "SELECT 3", OK);
        run(other, "RPUSH list a b", b":2\r\n");
        wait(first, "BLPOP list 0");
        wait(second, "BLPOP other 0");
        run(other, "SWAPDB 2 3", OK);
        first.expect_reply(&array(&["list", "a"]));
        second.expect_nothing_more();
        expect_list(other, b"list", NOTHING);
        expect_list(first, b"list", &["b"]);
        run(first, "RPUSH other c", b":1\r\n");
        second.expect_nothing_more();
        run(first, "SWAPDB 3 2", OK);
        second.expect_reply(&array(&["other", "c"]));
    });
}

#[test]
fn a_push_in_another_database_does_not_wake() {
    with_two(|waiting, other| {
        run(waiting, "SELECT 4", OK);
        wait(waiting, "BLPOP apart 0");
        run(other, "RPUSH apart a", b":1\r\n");
        waiting.expect_nothing_more();
        run(other, "SELECT 4", OK);
        run(other, "RPUSH apart b", b":1\r\n");
        waiting.expect_reply(&array(&["apart", "b"]));
        run(other, "SELECT 0", OK);
        expect_list(other, b"apart", &["a"]);
    });
}

#[test]
fn stored_results_wake() {
    with_three(|first, second, other| {
        run(other, "RPUSH unsorted 3 1 2", b":3\r\n");
        run(other, "ZADD scores 2 b 1 a", b":2\r\n");
        wait(first, "BLPOP sorted 0");
        wait(second, "BZPOPMIN union 0");
        run(other, "SORT unsorted STORE sorted", b":3\r\n");
        first.expect_reply(&array(&["sorted", "1"]));
        run(other, "ZUNIONSTORE union 1 scores", b":2\r\n");
        second.expect_reply(&array(&["union", "a", "1"]));
        expect_list(other, b"sorted", &["2", "3"]);
        run(other, "ZCARD union", b":1\r\n");
    });
}

#[test]
fn moved_values_wake_the_next_client() {
    with_three(|first, second, other| {
        wait(first, "BLMOVE start middle LEFT RIGHT 0");
        wait(second, "BLPOP middle 0");
        run(other, "RPUSH source a", b":1\r\n");
        run(other, "LMOVE source start LEFT LEFT", &bulk(b"a"));
        first.expect_reply(&bulk(b"a"));
        second.expect_reply(&array(&["middle", "a"]));
        run(other, "EXISTS source start middle", b":0\r\n");
    });
}

#[test]
fn a_push_in_a_transaction_wakes_after_exec() {
    with_two(|waiting, other| {
        wait(waiting, "BLPOP queued 0");
        queue(other, &["RPUSH queued a b", "LLEN queued"]);
        waiting.expect_nothing_more();
        run(other, "EXEC", b"*2\r\n:2\r\n:2\r\n");
        waiting.expect_reply(&array(&["queued", "a"]));
        expect_list(other, b"queued", &["b"]);
    });
}

#[test]
fn a_push_taken_back_in_a_transaction_wakes_nobody() {
    with_two(|waiting, other| {
        wait(waiting, "BLPOP back 0");
        let lines = ["RPUSH back a", "LPOP back", "RPUSH back b", "DEL back"];
        queue(other, &lines);
        run(other, "EXEC", b"*4\r\n:1\r\n$1\r\na\r\n:1\r\n:1\r\n");
        waiting.expect_nothing_more();
        run(other, "RPUSH back c", b":1\r\n");
        waiting.expect_reply(&array(&["back", "c"]));
    });
}

#[test]
fn a_woken_client_takes_the_value_after_the_transaction() {
    with_two(|waiting, other| {
        wait(waiting, "BLPOP changed 0");
        queue(other, &["LPUSH changed a", "LSET changed 0 b"]);
        run(other, "EXEC", &[b"*2\r\n:1\r\n", OK].concat());
        waiting.expect_reply(&array(&["changed", "b"]));
        wait(waiting, "BLPOP changed 0");
        queue(other, &["LPUSH changed a", "LPUSH changed c"]);
        run(other, "EXEC", b"*2\r\n:1\r\n:2\r\n");
        waiting.expect_reply(&array(&["changed", "c"]));
        expect_list(other, b"changed", &["a"]);
    });
}

#[test]
fn keys_pushed_together_are_taken_in_the_order_of_the_request() {
    with_two(|waiting, other| {
        wait(waiting, "BLPOP one two 0");
        queue(other, &["RPUSH two b", "RPUSH one a"]);
        run(other, "EXEC", b"*2\r\n:1\r\n:1\r\n");
        waiting.expect_reply(&array(&["one", "a"]));
        expect_list(other, b"two", &["b"]);
    });
}

#[test]
fn a_closed_client_takes_nothing() {
    on_connection(|other| {
        then_disconnect(|waiting| wait(waiting, "BLPOP left 0"));
        then_disconnect(|waiting| wait(waiting, "BLMOVE left target LEFT LEFT 0"));
        other.expect_nothing_more();
        run(other, "RPUSH left a", b":1\r\n");
        expect_list(other, b"left", &["a"]);
        run(other, "EXISTS target", b":0\r\n");
    });
}

#[test]
fn requests_behind_a_waiting_one_are_answered_in_order() {
    with_two(|waiting, other| {
        let lines = [
            "BLPOP behind 0",
            "SET after done",
            "LLEN behind",
            "BLPOP behind 0",
            "GET after",
            "BLPOP behind 0",
            "PING",
        ];
        waiting.send(&lines.map(line).concat());
        waiting.expect_nothing_more();
        get(other, b"after", MISSING);
        run(other, "RPUSH behind a b", b":2\r\n");
        waiting.expect_reply(&array(&["behind", "a"]));
        waiting.expect_reply(&[OK, b":1\r\n"].concat());
        waiting.expect_reply(&array(&["behind", "b"]));
        waiting.expect_reply(&bulk(b"done"));
        waiting.expect_nothing_more();
        run(other, "RPUSH behind c", b":1\r\n");
        waiting.expect_reply(&array(&["behind", "c"]));
        waiting.expect_reply(b"+PONG\r\n");
    });
}

#[test]
fn waiting_clients_do_not_stop_others() {
    with_three(|first, second, other| {
        wait(first, "BLPOP quiet 0");
        wait(second, "BZPOPMIN quiet 0");
        for number in 0..100 {
            run(other, &format!("SET busy {number}"), OK);
            get(other, b"busy", &bulk(number.to_string().as_bytes()));
        }
        on_connection(|new| run(new, "PING", b"+PONG\r\n"));
        first.expect_nothing_more();
        second.expect_nothing_more();
    });
}

#[test]
fn changes_by_a_woken_client_abort_a_transaction() {
    with_three(|first, watching, other| {
        run(other, "RPUSH watched-target old", b":1\r\n");
        for (key, line, reply) in [
            ("watched", "BLPOP watched 0", array(&["watched", "a"])),
            (
                "watched-target",
                "BLMOVE watched watched-target LEFT LEFT 0",
                bulk(b"a"),
            ),
        ] {
            wait(first, line);
            run(watching, &format!("WATCH {key}"), OK);
            queue(watching, &["PING"]);
            run(other, "RPUSH watched a", b":1\r\n");
            first.expect_reply(&reply);
            run(watching, "EXEC", ABORTED);
        }
        run(other, "EXISTS watched", b":0\r\n");
    });
}

#[test]
fn a_key_of_another_type_wakes_once_it_is_a_list() {
    with_two(|waiting, other| {
        wait(waiting, "BLPOP typed 0");
        run(other, "SET typed text", OK);
        waiting.expect_nothing_more();
        run(other, "RPUSH typed-list a b", b":2\r\n");
        run(other, "RENAME typed-list typed", OK);
        waiting.expect_reply(&array(&["typed", "a"]));
        expect_list(other, b"typed", &["b"]);
    });
}

#[test]
fn only_clients_that_wait_for_the_type_wake() {
    with_three(|first, second, other| {
        wait(first, "BLPOP either 0");
        wait(second, "BZPOPMIN either 0");
        run(other, "ZADD either 1 a", b":1\r\n");
        second.expect_reply(&array(&["either", "a", "1"]));
        first.expect_nothing_more();
        wait(second, "BZPOPMIN either 0");
        run(other, "RPUSH either b", b":1\r\n");
        first.expect_reply(&array(&["either", "b"]));
        second.expect_nothing_more();
    });
}

#[test]
fn an_expired_list_is_not_taken() {
    with_two(|waiting, other| {
        run(other, "RPUSH expired a", b":1\r\n");
        run(other, "PEXPIRE expired 1", b":1\r\n");
        sleep(Duration::from_millis(20));
        wait(waiting, "BLPOP expired 0");
        queue(other, &["RPUSH expired b", "PEXPIRE expired 0"]);
        run(other, "EXEC", b"*2\r\n:1\r\n:1\r\n");
        waiting.expect_nothing_more();
        run(other, "RPUSH expired c d", b":2\r\n");
        waiting.expect_reply(&array(&["expired", "c"]));
        expect_list(other, b"expired", &["d"]);
        run(other, "TTL expired", b":-1\r\n");
    });
}

#[test]
fn many_clients_wait_for_one_key() {
    on_connections(WAITING + 1, |connections| {
        let (other, waiting) = connections.split_first_mut().unwrap();
        for connection in waiting.iter_mut() {
            connection.send(&line("BLPOP crowd 0"));
        }
        waiting[WAITING - 1].expect_nothing_more();
        let mut expected: Vec<_> = (0..WAITING)
            .map(|number| array(&["crowd".to_string(), format!("{number:03}")]))
            .collect();
        for number in 0..WAITING / 2 {
            run(other, &format!("RPUSH crowd {number:03}"), b":1\r\n");
        }
        let rest: Vec<_> = (WAITING / 2..WAITING)
            .map(|number| format!("{number:03}"))
            .collect();
        let mut push: Vec<&[u8]> = vec![b"RPUSH", b"crowd"];
        push.extend(rest.iter().map(String::as_bytes));
        exchange(other, &request(&push), b":100\r\n");
        let length = expected[0].len();
        let mut received: Vec<_> = waiting
            .iter_mut()
            .map(|connection| connection.receive_exactly(length))
            .collect();
        expected.sort();
        received.sort();
        assert!(expected == received, "a value is missing or came twice");
        run(other, "EXISTS crowd", b":0\r\n");
    });
}
