use support::{
    Connection, MISSING, OK, array, bulk, check, expect_list, expect_set, get, on_connection,
    on_connections, run,
};

const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const TWO: &[u8] = b":2\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const STOPPED: &[u8] = b"*-1\r\n";
const DONE: &[u8] = b"*1\r\n+PONG\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const NO_DATABASE: &[u8] = b"-ERR DB index is out of range\r\n";
const SAME: &[u8] = b"-ERR source and destination objects are the same\r\n";
const SELECT_COUNT: &[u8] = b"-ERR wrong number of arguments for 'select' command\r\n";
const MOVE_COUNT: &[u8] = b"-ERR wrong number of arguments for 'move' command\r\n";

fn select(connection: &mut Connection, database: usize) {
    run(connection, &format!("SELECT {database}"), OK);
}

fn transaction(connection: &mut Connection, steps: &[(&str, &[u8])]) {
    run(connection, "MULTI", OK);
    for (line, _) in steps {
        run(connection, line, QUEUED);
    }
    let mut replies = format!("*{}\r\n", steps.len()).into_bytes();
    replies.extend(steps.iter().flat_map(|(_, reply)| *reply));
    run(connection, "EXEC", &replies);
}

fn check_watch(key: &str, changes: &[(&str, &[u8])], reply: &[u8]) {
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        select(first, 1);
        run(first, &format!("SET {key} value"), OK);
        run(first, &format!("WATCH {key}"), OK);
        for (line, reply) in changes {
            run(second, line, reply);
        }
        run(first, "MULTI", OK);
        run(first, "PING", QUEUED);
        run(first, "EXEC", reply);
    });
}

#[test]
fn select_stays_after_exec() {
    on_connection(|connection| {
        select(connection, 1);
        transaction(
            connection,
            &[
                ("SET stays one", OK),
                ("SELECT 2", OK),
                ("GET stays", MISSING),
                ("SET stays two", OK),
                ("SELECT 16", NO_DATABASE),
                ("GET stays", b"$3\r\ntwo\r\n"),
            ],
        );
        get(connection, b"stays", &bulk(b"two"));
        select(connection, 1);
        get(connection, b"stays", &bulk(b"one"));
    });
}

#[test]
fn select_that_never_runs() {
    check(&[
        ("SELECT 3", OK),
        ("SET never three", OK),
        ("MULTI", OK),
        ("SELECT 4", QUEUED),
        ("DISCARD", OK),
        ("GET never", b"$5\r\nthree\r\n"),
        ("MULTI", OK),
        ("SELECT 4", QUEUED),
        ("SELECT", SELECT_COUNT),
        ("EXEC", ABORTED),
        ("GET never", b"$5\r\nthree\r\n"),
        ("MULTI", OK),
        ("MOVE never", MOVE_COUNT),
        ("EXEC", ABORTED),
        ("GET never", b"$5\r\nthree\r\n"),
    ]);
}

#[test]
fn select_of_a_stopped_transaction() {
    on_connection(|connection| {
        select(connection, 5);
        run(connection, "SET stopped five", OK);
        run(connection, "WATCH stopped", OK);
        run(connection, "SET stopped again", OK);
        run(connection, "MULTI", OK);
        run(connection, "SELECT 6", QUEUED);
        run(connection, "EXEC", STOPPED);
        get(connection, b"stopped", &bulk(b"again"));
    });
}

#[test]
fn copy_and_move_inside_a_transaction() {
    on_connection(|connection| {
        transaction(
            connection,
            &[
                ("SET inside value", OK),
                ("COPY inside inside DB 7", ONE),
                ("COPY inside inside DB 7", ZERO),
                ("COPY inside inside DB 16", NO_DATABASE),
                ("MOVE inside 7", ZERO),
                ("MOVE inside 0", SAME),
                ("MOVE inside 8", ONE),
                ("EXISTS inside", ZERO),
                ("SELECT 8", OK),
                ("GET inside", b"$5\r\nvalue\r\n"),
                ("MOVE inside 0", ONE),
            ],
        );
        run(connection, "EXISTS inside", ZERO);
        select(connection, 0);
        get(connection, b"inside", &bulk(b"value"));
    });
}

#[test]
fn the_same_name_changed_in_another_database() {
    check_watch("other", &[("SET other new", OK), ("DEL other", ONE)], DONE);
}

#[test]
fn the_watched_key_changed_in_its_database() {
    check_watch("own", &[("SELECT 1", OK), ("SET own new", OK)], STOPPED);
}

#[test]
fn the_watched_key_copied_to_another_database() {
    let changes = [("SELECT 1", OK), ("COPY copied copied DB 2", ONE)];
    check_watch("copied", &changes, DONE);
}

#[test]
fn the_watched_key_moved_away() {
    check_watch("away", &[("SELECT 1", OK), ("MOVE away 2", ONE)], STOPPED);
}

#[test]
fn a_move_that_moves_nothing() {
    let changes = [("SET nothing zero", OK), ("MOVE nothing 1", ZERO)];
    check_watch("nothing", &changes, DONE);
}

#[test]
fn copy_from_another_database_onto_the_watched_key() {
    let changes = [
        ("SET target zero", OK),
        ("COPY target target DB 1 REPLACE", ONE),
    ];
    check_watch("target", &changes, STOPPED);
    let changes = [
        ("SET target-2 zero", OK),
        ("COPY target-2 target-2 DB 1", ZERO),
    ];
    check_watch("target-2", &changes, DONE);
}

#[test]
fn a_missing_watched_key_that_arrives() {
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        select(first, 9);
        for line in ["MOVE arrives 9", "COPY arrives arrives-2 DB 9"] {
            run(first, "WATCH arrives arrives-2", OK);
            run(second, "SET arrives value", OK);
            run(second, line, ONE);
            run(first, "MULTI", OK);
            run(first, "PING", QUEUED);
            run(first, "EXEC", STOPPED);
        }
    });
}

#[test]
fn select_between_watch_and_multi() {
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        for (changed, reply) in [(0, STOPPED), (10, b"*1\r\n$3\r\nten\r\n")] {
            select(first, 10);
            run(first, "SET between ten", OK);
            select(first, 0);
            run(first, "WATCH between", OK);
            select(first, 10);
            if changed == 0 {
                run(second, "SET between new", OK);
            } else {
                select(second, 10);
                run(second, "SET between ten", OK);
            }
            run(first, "MULTI", OK);
            run(first, "GET between", QUEUED);
            run(first, "EXEC", reply);
            get(first, b"between", &bulk(b"ten"));
        }
    });
}

#[test]
fn the_same_name_watched_in_two_databases() {
    on_connections(2, |connections| {
        let [first, second] = connections else {
            unreachable!()
        };
        for changed in [11, 12] {
            for database in [11, 12] {
                select(first, database);
                run(first, "WATCH twice", OK);
            }
            select(first, 0);
            select(second, changed);
            run(second, "SET twice new", OK);
            run(first, "MULTI", OK);
            run(first, "PING", QUEUED);
            run(first, "EXEC", STOPPED);
        }
        select(first, 11);
        run(first, "WATCH twice", OK);
        run(first, "UNWATCH", OK);
        select(second, 11);
        run(second, "SET twice newer", OK);
        transaction(first, &[("GET twice", b"$5\r\nnewer\r\n")]);
    });
}

#[test]
fn commands_with_several_keys() {
    on_connection(|connection| {
        for (database, value) in [(13, "x"), (14, "y")] {
            select(connection, database);
            run(connection, &format!("MSET a {value}1 b {value}2"), OK);
            run(connection, &format!("RPUSH from {value}1 {value}2"), TWO);
            run(connection, &format!("SADD set {value}1 {value}2"), TWO);
            run(connection, &format!("SADD set-2 {value}2"), ONE);
        }
        select(connection, 13);
        run(connection, "MSET c x3", OK);
        run(connection, "SINTERSTORE both set set-2", ONE);
        run(connection, "RPOPLPUSH from to", &bulk(b"x2"));
        run(connection, "RENAME a d", OK);
        run(connection, "MSETNX a 1 b 2", ZERO);
        run(connection, "EXISTS a b c d", b":3\r\n");
        expect_set(connection, b"both", &["x2"]);
        expect_list(connection, b"to", &["x2"]);
        select(connection, 14);
        run(connection, "MGET a b", &array(&["y1", "y2"]));
        run(connection, "EXISTS c d both to", ZERO);
        expect_list(connection, b"from", &["y1", "y2"]);
        run(connection, "DEL a b c d", TWO);
        select(connection, 13);
        run(connection, "MGET d b c", &array(&["x1", "x2", "x3"]));
    });
}
