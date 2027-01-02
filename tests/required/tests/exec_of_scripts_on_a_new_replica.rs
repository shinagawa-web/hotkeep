use support::{Connection, OK, OwnServer, free_port, request, run, start_server};

const QUEUED: &[u8] = b"+QUEUED\r\n";
const READ_ONLY: &[u8] = b"-EXECABORT Transaction discarded because of: \
    READONLY You can't write against a read only replica.\r\n";
const LIBRARY: &str = "#!lua name=numbers
    server.register_function('change', function() return 1 end)
    server.register_function{
        function_name='read', callback=function() return 2 end, flags={'no-writes'}
    }";

fn queue_and_follow(words: &[&str]) -> (OwnServer, Connection) {
    let server = start_server();
    let mut connection = server.connect("queue: ");
    connection.send(&request(&[b"FUNCTION", b"LOAD", LIBRARY.as_bytes()]));
    connection.expect_reply(b"$7\r\nnumbers\r\n");
    run(&mut connection, "MULTI", OK);
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    connection.send(&request(&words));
    connection.expect_reply(QUEUED);
    let line = format!("REPLICAOF 127.0.0.1 {}", free_port().unwrap());
    run(&mut server.connect("follow: "), &line, OK);
    (server, connection)
}

fn check(words: &[&str], reply: &[u8]) {
    println!("{words:?}");
    let (_server, mut connection) = queue_and_follow(words);
    run(&mut connection, "EXEC", reply);
}

#[test]
fn a_queued_script_that_may_write_is_refused_as_a_write() {
    check(&["EVAL", "#!lua\nreturn 1", "0"], READ_ONLY);
    let write = "#!lua\nreturn redis.call('SET', KEYS[1], '1')";
    check(&["EVAL", write, "1", "number"], READ_ONLY);
    check(&["EVAL_RO", "#!lua\nreturn 1", "0"], READ_ONLY);
    check(&["FCALL", "change", "0"], READ_ONLY);
}

#[test]
fn a_queued_script_that_only_reads_is_run() {
    let reads = "#!lua flags=no-writes\nreturn 1";
    check(&["EVAL", reads, "0"], b"*1\r\n:1\r\n");
    check(&["EVAL", "return 1", "0"], b"*1\r\n:1\r\n");
    check(&["FCALL", "read", "0"], b"*1\r\n:2\r\n");
}
