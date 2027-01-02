use support::{bulk, exchange, on_connection, request, run, set};

const OK: &[u8] = b"+OK\r\n";
const ZERO: &[u8] = b":0\r\n";
const ONE: &[u8] = b":1\r\n";
const START: &[u8] = b"HYLL\x01\0\0\0\0\0\0\0\0\0\0\x80";

fn value(count: &[u8; 8], runs: &[u8]) -> Vec<u8> {
    [&START[..8], count, runs].concat()
}

fn not_counted(runs: &[u8]) -> Vec<u8> {
    [START, runs].concat()
}

#[test]
fn a_new_key_without_elements_has_one_run() {
    on_connection(|connection| {
        run(connection, "PFADD bytes-empty", ONE);
        run(connection, "PFMERGE bytes-merged", OK);
        run(connection, "PFMERGE bytes-from-none bytes-none", OK);
        for key in ["bytes-empty", "bytes-merged", "bytes-from-none"] {
            let get = request(&[b"GET", key.as_bytes()]);
            exchange(connection, &get, &bulk(&not_counted(b"\x7f\xff")));
        }
        run(connection, "PFCOUNT bytes-empty", ZERO);
        let counted = bulk(&value(&[0; 8], b"\x7f\xff"));
        exchange(connection, b"GET bytes-empty\r\n", &counted);
    });
}

#[test]
fn a_new_key_keeps_its_last_count_under_a_mark() {
    on_connection(|connection| {
        run(connection, "PFADD bytes-few a", ONE);
        let bytes = bulk(&not_counted(b"q\xa6\x84NW"));
        exchange(connection, b"GET bytes-few\r\n", &bytes);
        run(connection, "PFCOUNT bytes-few", ONE);
        let bytes = bulk(&value(b"\x01\0\0\0\0\0\0\0", b"q\xa6\x84NW"));
        exchange(connection, b"GET bytes-few\r\n", &bytes);
        run(connection, "PFADD bytes-few b", ONE);
        let bytes = bulk(&value(b"\x01\0\0\0\0\0\0\x80", b"q\xa6\x84K\xfb\x80BZ"));
        exchange(connection, b"GET bytes-few\r\n", &bytes);
        run(connection, "PFCOUNT bytes-few", b":2\r\n");
        run(connection, "PFMERGE bytes-few", OK);
        let bytes = bulk(&value(b"\x02\0\0\0\0\0\0\x80", b"q\xa6\x84K\xfb\x80BZ"));
        exchange(connection, b"GET bytes-few\r\n", &bytes);
    });
}

#[test]
fn a_change_joins_only_runs_near_it() {
    on_connection(|connection| {
        set(connection, b"bytes-raise", &not_counted(b"\x84\x7f\xfe"));
        for (before, after) in [
            (
                b"\x80\x80\x80\x80\x7f\xfb".as_slice(),
                b"\x84\x82\x7f\xfb".as_slice(),
            ),
            (b"\x80\x00\x80\x80\x80\x7f\xfa", b"\x84\x00\x82\x7f\xfa"),
            (
                b"\x80\x00\x00\x00\x00\x80\x80\x7f\xf8",
                b"\x84\x00\x00\x00\x00\x80\x80\x7f\xf8",
            ),
            (b"\x84\x80\x80\x7f\xfc", b"\x84\x80\x80\x7f\xfc"),
        ] {
            set(connection, b"bytes-runs", &not_counted(before));
            run(connection, "PFMERGE bytes-runs bytes-raise", OK);
            let bytes = bulk(&not_counted(after));
            exchange(connection, b"GET bytes-runs\r\n", &bytes);
        }
    });
}

#[test]
fn a_range_of_a_new_key_is_read_and_changed() {
    on_connection(|connection| {
        run(connection, "PFADD bytes-range a", ONE);
        exchange(
            connection,
            b"GETRANGE bytes-range 0 4\r\n",
            &bulk(b"HYLL\x01"),
        );
        let change = request(&[b"SETRANGE", b"bytes-range", b"8", b"\x4d\0\0\0\0\0\0\0"]);
        exchange(connection, &change, b":21\r\n");
        run(connection, "PFCOUNT bytes-range", b":77\r\n");
        run(connection, "SETRANGE bytes-range 0 J", b":21\r\n");
        run(
            connection,
            "PFCOUNT bytes-range",
            b"-WRONGTYPE Key is not a valid HyperLogLog string value.\r\n",
        );
    });
}
