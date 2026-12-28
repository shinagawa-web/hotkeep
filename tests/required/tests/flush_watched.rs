use support::{OK, on_connections, run};

const REFUSED: &[u8] = b"*-1\r\n";
const DONE: &[u8] = b"*1\r\n+PONG\r\n";

const FORMS: [&str; 8] = [
    "FLUSHALL",
    "FLUSHDB",
    "FLUSHALL ASYNC",
    "FLUSHDB ASYNC",
    "FLUSHALL SYNC",
    "FLUSHDB SYNC",
    "flushall async",
    "FlushDB Sync",
];

#[test]
fn a_watched_key_that_was_there_counts_as_changed() {
    on_connections(2, |connections| {
        let [watcher, other] = connections else {
            unreachable!()
        };
        for form in FORMS {
            for by_other in [true, false] {
                for (watched, reply) in [
                    ("present", REFUSED),
                    ("missing", DONE),
                    ("missing present", REFUSED),
                    ("list", REFUSED),
                ] {
                    println!("{form} {watched}");
                    run(watcher, "SET present value", OK);
                    run(watcher, "RPUSH list a", b":1\r\n");
                    run(watcher, &format!("WATCH {watched}"), OK);
                    let client = if by_other { &mut *other } else { &mut *watcher };
                    run(client, form, OK);
                    run(watcher, "MULTI", OK);
                    run(watcher, "PING", b"+QUEUED\r\n");
                    run(watcher, "EXEC", reply);
                }
            }
            run(watcher, "SET present value", OK);
            run(watcher, "WATCH present", OK);
            run(other, form, OK);
            run(other, "SET present value", OK);
            run(watcher, "MULTI", OK);
            run(watcher, "PING", b"+QUEUED\r\n");
            run(watcher, "EXEC", REFUSED);
            run(other, "DEL present", b":1\r\n");
        }
    });
}
