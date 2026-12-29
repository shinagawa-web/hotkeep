use support::{OK, check, on_connection, on_connections, run};

const ONE: &[u8] = b":1\r\n";
const EMPTY: &[u8] = b"*0\r\n";
const RUN: &[u8] = b"*1\r\n+PONG\r\n";
const BAD_CONDITION: &[u8] =
    b"-EXECABORT Transaction discarded because of: invalid check condition syntax\r\n";
const ABORTED_BY_TYPE: &[u8] = b"-EXECABORT Transaction discarded because of: WRONGTYPE Operation against a key holding the wrong kind of value\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const NO_MULTI: &[u8] = b"-ERR EXEC without MULTI\r\n";
const QUEUED: &[u8] = b"+QUEUED\r\n";
const NOT_RUN: &[u8] = b"*-1\r\n";

fn check_exec(steps: &[(&str, &[u8])]) {
    on_connection(|connection| {
        for (conditions, reply) in steps {
            println!("{conditions}");
            run(connection, "MULTI", OK);
            run(connection, "PING", QUEUED);
            run(connection, &format!("EXEC {conditions}"), reply);
            run(connection, "PING", b"+PONG\r\n");
        }
    });
}

fn check_keys(steps: &[(&str, &[u8])]) {
    on_connection(|connection| {
        for (line, reply) in steps {
            println!("{line}");
            run(connection, &format!("COMMAND GETKEYS {line}"), reply);
        }
    });
}

#[test]
fn ifne() {
    check(&[("SET ifne value", OK)]);
    check_exec(&[
        ("IFNE ifne value", NOT_RUN),
        ("IFNE ifne other", RUN),
        ("IFNE ifne VALUE", RUN),
        ("IFNE ifne valu", RUN),
        ("IFNE ifne_missing value", RUN),
    ]);
}

#[test]
fn nx() {
    check(&[("SET nx value", OK)]);
    check_exec(&[("NX nx", NOT_RUN), ("NX nx_missing", RUN)]);
}

#[test]
fn xx() {
    check(&[("SET xx value", OK)]);
    check_exec(&[("XX xx", RUN), ("XX xx_missing", NOT_RUN)]);
}

#[test]
fn several_conditions_that_are_true() {
    check(&[("SET true value", OK), ("SET true_too other", OK)]);
    check_exec(&[
        ("XX true NX true_missing", RUN),
        ("XX true IFEQ true value", RUN),
        ("IFEQ true value IFNE true_too value", RUN),
        (
            "IFNE true other NX true_missing IFEQ true_too other XX true_too",
            RUN,
        ),
        ("IFEQ true value IFEQ true_too other XX true", RUN),
        ("XX true XX true", RUN),
    ]);
}

#[test]
fn one_false_condition_of_several() {
    check(&[("SET false value", OK)]);
    check_exec(&[
        ("XX false NX false", NOT_RUN),
        ("NX false XX false", NOT_RUN),
        ("XX false IFEQ false other", NOT_RUN),
        ("IFEQ false value IFNE false value", NOT_RUN),
        (
            "IFNE false other IFEQ false value XX false_missing",
            NOT_RUN,
        ),
    ]);
}

#[test]
fn small_letters() {
    check(&[("SET small value", OK)]);
    check_exec(&[
        ("xx small", RUN),
        ("nx small", NOT_RUN),
        ("ifne small other", RUN),
        ("ifeq small value Xx small", RUN),
    ]);
}

#[test]
fn words_as_keys_and_values() {
    check(&[("SET XX NX", OK)]);
    check_exec(&[
        ("XX XX", RUN),
        ("IFNE XX NX", NOT_RUN),
        ("IFNE XX XX NX NX", RUN),
    ]);
}

#[test]
fn wrong_number_of_words() {
    check(&[("SET words value", OK)]);
    check_exec(&[
        ("XX", BAD_CONDITION),
        ("NX", BAD_CONDITION),
        ("IFNE", BAD_CONDITION),
        ("IFNE words", BAD_CONDITION),
        ("IFEQ words", BAD_CONDITION),
        ("XX words other", BAD_CONDITION),
        ("IFNE words other third", BAD_CONDITION),
        ("XX words IFEQ words", BAD_CONDITION),
        ("XX words NX", BAD_CONDITION),
        ("XX words", RUN),
    ]);
}

#[test]
fn unknown_words() {
    check(&[("SET unknown value", OK)]);
    check_exec(&[
        ("NONSENSE unknown", BAD_CONDITION),
        ("GT unknown", BAD_CONDITION),
        ("XX unknown NONSENSE unknown", BAD_CONDITION),
        ("NX unknown NONSENSE unknown", BAD_CONDITION),
        ("NX unknown", NOT_RUN),
    ]);
}

#[test]
fn ifeq_of_another_type() {
    check(&[("RPUSH ifeq_list a", ONE)]);
    check_exec(&[("IFEQ ifeq_list a", ABORTED_BY_TYPE)]);
}

#[test]
fn ifne_of_another_type() {
    check(&[("RPUSH ifne_list a", ONE)]);
    check_exec(&[("IFNE ifne_list a", ABORTED_BY_TYPE)]);
}

#[test]
fn presence_of_another_type() {
    check(&[("RPUSH present_list a", ONE)]);
    check_exec(&[("XX present_list", RUN), ("NX present_list", NOT_RUN)]);
}

#[test]
fn first_condition_that_stops() {
    check(&[("RPUSH order_list a", ONE)]);
    check_exec(&[
        ("XX order_missing IFEQ order_list a", NOT_RUN),
        ("IFEQ order_list a XX order_missing", ABORTED_BY_TYPE),
        ("XX order_list IFNE order_list a", ABORTED_BY_TYPE),
    ]);
}

#[test]
fn numbers_are_compared_as_bytes() {
    check(&[("SET number 12", OK)]);
    check_exec(&[("IFNE number 12", NOT_RUN), ("IFNE number 012", RUN)]);
}

#[test]
fn without_multi() {
    check(&[
        ("SET without value", OK),
        ("EXEC XX without", NO_MULTI),
        ("EXEC NX without", NO_MULTI),
        ("EXEC IFNE without other", NO_MULTI),
        ("EXEC NONSENSE", NO_MULTI),
        ("MULTI", OK),
        ("PING", QUEUED),
        ("EXEC XX without", RUN),
        ("EXEC XX without", NO_MULTI),
    ]);
}

#[test]
fn after_an_error_in_the_queue() {
    check(&[
        ("SET error value", OK),
        ("MULTI", OK),
        (
            "GET",
            b"-ERR wrong number of arguments for 'get' command\r\n",
        ),
        ("EXEC XX error", ABORTED),
        ("MULTI", OK),
        (
            "GET",
            b"-ERR wrong number of arguments for 'get' command\r\n",
        ),
        ("EXEC XX error_missing", ABORTED),
        ("MULTI", OK),
        ("PING", QUEUED),
        ("EXEC XX error", RUN),
    ]);
}

#[test]
fn conditions_come_before_the_commands() {
    check(&[
        ("MULTI", OK),
        ("SET before value", QUEUED),
        ("INCR before_count", QUEUED),
        ("EXEC NX before", b"*2\r\n+OK\r\n:1\r\n"),
        ("MULTI", OK),
        ("SET before other", QUEUED),
        ("INCR before_count", QUEUED),
        ("EXEC NX before", NOT_RUN),
        ("GET before", b"$5\r\nvalue\r\n"),
        ("GET before_count", b"$1\r\n1\r\n"),
        ("MULTI", OK),
        ("SET before other", QUEUED),
        ("EXEC IFNE before other", b"*1\r\n+OK\r\n"),
        ("GET before", b"$5\r\nother\r\n"),
    ]);
}

#[test]
fn a_false_condition_ends_the_transaction() {
    check(&[
        ("SET ends value", OK),
        ("MULTI", OK),
        ("SET ends other", QUEUED),
        ("EXEC NX ends", NOT_RUN),
        ("EXEC", NO_MULTI),
        ("GET ends", b"$5\r\nvalue\r\n"),
    ]);
}

#[test]
fn getkeys_ifeq() {
    check_keys(&[
        ("EXEC IFEQ a b", b"*1\r\n$1\r\na\r\n"),
        ("exec ifeq a b", b"*1\r\n$1\r\na\r\n"),
    ]);
}

#[test]
fn getkeys_ifne() {
    check_keys(&[("EXEC IFNE a b", b"*1\r\n$1\r\na\r\n")]);
}

#[test]
fn getkeys_nx() {
    check_keys(&[("EXEC NX a", b"*1\r\n$1\r\na\r\n")]);
}

#[test]
fn getkeys_xx() {
    check_keys(&[("EXEC XX a", b"*1\r\n$1\r\na\r\n")]);
}

#[test]
fn getkeys_several() {
    check_keys(&[
        (
            "EXEC XX a NX b IFEQ c d IFNE e f",
            b"*4\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n$1\r\ne\r\n",
        ),
        ("EXEC XX a XX a", b"*2\r\n$1\r\na\r\n$1\r\na\r\n"),
        ("EXEC IFEQ XX NX XX b", b"*2\r\n$2\r\nXX\r\n$1\r\nb\r\n"),
    ]);
}

#[test]
fn getkeys_without_keys() {
    check_keys(&[
        ("EXEC", EMPTY),
        ("EXEC XX", EMPTY),
        ("EXEC IFEQ", EMPTY),
        ("EXEC IFEQ a", EMPTY),
        ("EXEC NONSENSE a", EMPTY),
        ("EXEC XX a NONSENSE b", EMPTY),
    ]);
}

#[test]
fn with_watch() {
    check(&[("SET watched value", OK)]);
    on_connections(2, |connections| {
        for (change, conditions, reply) in [
            ("PING", "XX watched", RUN),
            ("PING", "NX watched", NOT_RUN),
            ("SET watched value", "XX watched", NOT_RUN),
            ("SET watched value", "NX watched", NOT_RUN),
            ("PING", "IFNE watched other", RUN),
        ] {
            println!("{change}, {conditions}");
            let answer: &[u8] = if change == "PING" { b"+PONG\r\n" } else { OK };
            run(&mut connections[0], "WATCH watched", OK);
            run(&mut connections[1], change, answer);
            run(&mut connections[0], "MULTI", OK);
            run(&mut connections[0], "PING", QUEUED);
            run(&mut connections[0], &format!("EXEC {conditions}"), reply);
        }
    });
}

#[test]
fn a_false_condition_ends_the_watch() {
    check(&[("SET ended value", OK)]);
    on_connections(2, |connections| {
        run(&mut connections[0], "WATCH ended", OK);
        run(&mut connections[0], "MULTI", OK);
        run(&mut connections[0], "PING", QUEUED);
        run(&mut connections[0], "EXEC NX ended", NOT_RUN);
        run(&mut connections[1], "SET ended other", OK);
        run(&mut connections[0], "MULTI", OK);
        run(&mut connections[0], "PING", QUEUED);
        run(&mut connections[0], "EXEC", RUN);
    });
}
