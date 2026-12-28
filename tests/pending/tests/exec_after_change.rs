use support::{Connection, MISSING, OK, bulk, get, on_connection, on_connections, run};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const NOT_RUN: &[u8] = b"*-1\r\n";
const RUN: &[u8] = b"*1\r\n+OK\r\n";
const NO_MULTI: &[u8] = b"-ERR EXEC without MULTI\r\n";
const DISCARD_NO_MULTI: &[u8] = b"-ERR DISCARD without MULTI\r\n";
const UNKNOWN: &[u8] = b"-ERR unknown command 'NOSUCH', with args beginning with: \r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const NO_CONDITION: &[u8] =
    b"-EXECABORT Transaction discarded because of: invalid check condition syntax\r\n";

fn start(connection: &mut Connection, name: &str) {
    run(connection, &format!("WATCH {name}"), OK);
    run(connection, "MULTI", OK);
    run(connection, &format!("SET {name}-queued 1"), QUEUED);
}

fn expect_ended(connection: &mut Connection, name: &str) {
    let key = format!("{name}-queued");
    get(connection, key.as_bytes(), MISSING);
    run(connection, "EXEC", NO_MULTI);
    run(connection, "DISCARD", DISCARD_NO_MULTI);
}

fn check_changed(name: &str, exec: &str) {
    println!("{exec}");
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        start(watcher, name);
        run(other, &format!("SET {name} 1"), OK);
        run(watcher, exec, NOT_RUN);
        expect_ended(watcher, name);
        get(watcher, name.as_bytes(), &bulk(b"1"));
        run(other, &format!("SET {name} 2"), OK);
        run(watcher, "MULTI", OK);
        run(watcher, &format!("SET {name}-queued 2"), QUEUED);
        run(watcher, "EXEC", RUN);
        get(watcher, format!("{name}-queued").as_bytes(), &bulk(b"2"));
    });
}

#[test]
fn wrong_arguments_after_a_change() {
    check_changed("one", "EXEC x");
    check_changed("many", "EXEC x y z w");
    check_changed("short", "EXEC IFEQ");
}

#[test]
fn a_condition_after_a_change() {
    check_changed("missing", "EXEC IFEQ missing-key 1");
    check_changed("equal", "EXEC IFEQ equal 1");
    check_changed("different", "EXEC IFEQ different 5");
}

#[test]
fn a_condition_on_a_missing_key_without_a_change() {
    on_connection(|connection| {
        start(connection, "unchanged-missing");
        run(connection, "EXEC IFEQ missing-key 1", NOT_RUN);
        expect_ended(connection, "unchanged-missing");
    });
}

#[test]
fn wrong_arguments_without_a_change() {
    on_connection(|connection| {
        for (name, exec) in [("same", "EXEC x"), ("same-many", "EXEC x y z w")] {
            start(connection, name);
            run(connection, exec, NO_CONDITION);
            expect_ended(connection, name);
        }
    });
}

#[test]
fn an_earlier_error_comes_before_the_change() {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        for (name, exec) in [("failed", "EXEC"), ("failed-wrong", "EXEC x")] {
            start(watcher, name);
            run(watcher, "NOSUCH", UNKNOWN);
            run(other, &format!("SET {name} 1"), OK);
            run(watcher, exec, ABORTED);
            expect_ended(watcher, name);
        }
    });
}

#[test]
fn a_change_before_multi() {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        run(watcher, "WATCH early", OK);
        run(other, "SET early 1", OK);
        run(watcher, "EXEC x", NO_MULTI);
        run(watcher, "MULTI", OK);
        run(watcher, "SET early-queued 1", QUEUED);
        run(watcher, "EXEC x", NOT_RUN);
        expect_ended(watcher, "early");
    });
}
