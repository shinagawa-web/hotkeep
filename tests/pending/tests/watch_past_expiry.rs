use support::{Connection, OK, on_connections, run};

type Step<'a> = (&'a str, &'a [u8]);

const DONE: &[u8] = b"*0\r\n";
const REFUSED: &[u8] = b"*-1\r\n";
const ONE: &[u8] = b":1\r\n";
const ZERO: &[u8] = b":0\r\n";
const SUM: &[u8] = b"*2\r\n:1\r\n:1\r\n";
const MISSING: &[u8] = b"$-1\r\n";

fn run_all(connection: &mut Connection, key: &str, steps: &[Step]) {
    for (line, reply) in steps {
        run(connection, &line.replace("key", key), reply);
    }
}

fn check(name: &str, start: &[Step], changes: &[Step], result: &[u8]) {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        for (number, change) in changes.iter().enumerate() {
            for by_other in [false, true] {
                println!("{}", change.0);
                let key = format!("{name}-{number}-{by_other}");
                run_all(watcher, &key, start);
                run_all(watcher, &key, &[("WATCH key", OK)]);
                let client = if by_other { &mut *other } else { &mut *watcher };
                run_all(client, &key, &[*change]);
                run_all(watcher, &key, &[("MULTI", OK), ("EXEC", result)]);
            }
        }
    });
}

#[test]
fn a_missing_key_set_in_the_past_is_not_changed() {
    let changes = [
        ("SET key 1 PXAT 1", OK),
        ("SET key 1 EXAT 1", OK),
        ("SET key 1 NX PXAT 1", OK),
        ("SET key 1 GET PXAT 1", MISSING),
        ("INCREX key PXAT 1", SUM),
        ("INCREX key EXAT 1", SUM),
        ("INCREX key PXAT 1 ENX", SUM),
    ];
    check("set-missing", &[], &changes, DONE);
}

#[test]
fn a_key_that_exists_is_changed_by_a_past_time() {
    let changes = [
        ("SET key 1 PXAT 1", OK),
        ("SET key 1 EXAT 1", OK),
        ("SET key 1 XX PXAT 1", OK),
        ("INCREX key PXAT 1", SUM),
        ("INCREX key EXAT 1", SUM),
        ("GETEX key PXAT 1", b"$1\r\n0\r\n"),
        ("GETEX key EXAT 1", b"$1\r\n0\r\n"),
        ("EXPIREAT key 1", ONE),
        ("PEXPIREAT key 1", ONE),
        ("EXPIRE key -1", ONE),
    ];
    check("set-present", &[("SET key 0", OK)], &changes, REFUSED);
}

#[test]
fn a_missing_key_is_not_changed_by_a_past_time_alone() {
    let changes = [
        ("SET key 1 XX PXAT 1", MISSING),
        ("GETEX key PXAT 1", MISSING),
        ("EXPIREAT key 1", ZERO),
        ("HEXPIREAT key 1 FIELDS 1 a", b"*1\r\n:-2\r\n"),
        ("HSETEX key PXAT 1 FIELDS 1 a 1", ONE),
    ];
    check("missing", &[], &changes, DONE);
}

#[test]
fn msetex_in_the_past_always_changes_a_key() {
    let changes = [
        ("MSETEX 1 key 1 PXAT 1", ONE),
        ("MSETEX 1 key 1 EXAT 1", ONE),
    ];
    check("msetex-missing", &[], &changes, REFUSED);
    check("msetex-present", &[("SET key 0", OK)], &changes, REFUSED);
}

#[test]
fn a_past_time_that_is_refused_changes_nothing() {
    let changes: [Step; 2] = [
        (
            "SETEX key -1 1",
            b"-ERR invalid expire time in 'setex' command\r\n",
        ),
        (
            "PSETEX key 0 1",
            b"-ERR invalid expire time in 'psetex' command\r\n",
        ),
    ];
    check("refused-missing", &[], &changes, DONE);
    check("refused-present", &[("SET key 0", OK)], &changes, DONE);
}

#[test]
fn fields_with_a_past_time_change_a_hash_that_has_them() {
    let start: [Step; 1] = [("HSET key a 1 b 2", b":2\r\n")];
    let changed: [Step; 4] = [
        ("HEXPIREAT key 1 FIELDS 1 a", b"*1\r\n:2\r\n"),
        ("HEXPIREAT key 1 FIELDS 2 a b", b"*2\r\n:2\r\n:2\r\n"),
        ("HSETEX key PXAT 1 FIELDS 1 a 3", ONE),
        ("HSETEX key EXAT 1 FIELDS 2 a 3 b 4", ONE),
    ];
    check("fields-changed", &start, &changed, REFUSED);
    let unchanged: [Step; 2] = [
        ("HEXPIREAT key 1 FIELDS 1 c", b"*1\r\n:-2\r\n"),
        ("HSETEX key PXAT 1 FIELDS 1 c 3", ONE),
    ];
    check("fields-unchanged", &start, &unchanged, DONE);
}
