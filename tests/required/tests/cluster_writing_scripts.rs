use support::{Connection, OK, bulk, request, run, start_cluster_with_replicas};

const READ_ONLY: &[u8] = b"-READONLY You can't write against a read only replica.\r\n";
const ABORTED: &[u8] = b"-EXECABORT Transaction discarded because of previous errors.\r\n";
const LIBRARY: &str = "#!lua name=library\n\
    server.register_function('writes', function() return 1 end)\n\
    server.register_function{\
    function_name='reads', callback=function() return 1 end, flags={'no-writes'}}";

fn ask(connection: &mut Connection, words: &[&str], reply: &[u8]) {
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    connection.send(&request(&words));
    connection.expect_reply(reply);
}

#[test]
fn a_replica_does_not_start_a_script_that_may_write() {
    let servers = start_cluster_with_replicas(1, &[0]);
    let mut primary = servers[0].connect("primary: ");
    let mut replica = servers[1].connect("replica: ");
    let moved = format!("-MOVED 15495 127.0.0.1:{}\r\n", servers[0].port()).into_bytes();
    ask(
        &mut primary,
        &["FUNCTION", "LOAD", LIBRARY],
        &bulk(b"library"),
    );
    run(&mut primary, "WAIT 1 10000", b":1\r\n");
    run(&mut replica, "READONLY", OK);

    let deletes = "#!lua\nreturn server.call('del','a')";
    let reads = "#!lua flags=no-writes\nreturn 1";
    let crosses = "#!lua flags=allow-cross-slot-keys\nreturn 1";
    for (words, one_key, no_keys) in [
        (["EVAL", deletes], &*moved, READ_ONLY),
        (["EVAL_RO", deletes], &moved, READ_ONLY),
        (["EVAL", crosses], &moved, READ_ONLY),
        (["EVAL", reads], b":1\r\n", b":1\r\n"),
        (["EVAL", "return 1"], b":1\r\n", b":1\r\n"),
        (["FCALL", "writes"], &moved, READ_ONLY),
        (["FCALL", "reads"], b":1\r\n", b":1\r\n"),
    ] {
        let [name, text] = words;
        ask(&mut replica, &[name, text, "1", "a"], one_key);
        ask(&mut replica, &[name, text, "0"], no_keys);
    }

    let hash = "f5f5f5f5f5f5f5f5f5f5f5f5f5f5f5f5f5f5f5f5";
    let missing = b"-NOSCRIPT No matching script.\r\n";
    ask(&mut replica, &["EVALSHA", hash, "1", "a"], missing);
    let wrong = b"-ERR wrong number of arguments for 'eval' command\r\n";
    ask(&mut replica, &["EVAL", deletes], wrong);
    let unknown = b"-ERR Unexpected flag in script shebang: other\r\n";
    let script = "#!lua flags=other\nreturn 1";
    ask(&mut replica, &["EVAL", script, "1", "a"], unknown);

    for (count, reply) in [(&["1", "a"][..], &*moved), (&["0"], READ_ONLY)] {
        run(&mut replica, "MULTI", OK);
        ask(&mut replica, &[&["EVAL", deletes], count].concat(), reply);
        run(&mut replica, "EXEC", ABORTED);
    }
}

#[test]
fn a_replica_does_not_start_a_known_script_that_may_write() {
    let servers = start_cluster_with_replicas(1, &[0]);
    let mut replica = servers[1].connect("replica: ");
    let moved = format!("-MOVED 15495 127.0.0.1:{}\r\n", servers[0].port());
    let script = "#!lua\nreturn 1";
    let hash = "cb70127618f0b0be70c53cf6bfcfa54a29d9b0c0";
    ask(
        &mut replica,
        &["SCRIPT", "LOAD", script],
        &bulk(hash.as_bytes()),
    );
    run(&mut replica, "READONLY", OK);
    ask(&mut replica, &["EVALSHA", hash, "1", "a"], moved.as_bytes());
    ask(&mut replica, &["EVALSHA", hash, "0"], READ_ONLY);
}
