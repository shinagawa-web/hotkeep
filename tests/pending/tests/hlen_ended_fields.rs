use std::thread::sleep;
use std::time::Duration;
use support::{Connection, OK, exchange, request, run, start_server_with};

const ENDED: Duration = Duration::from_millis(50);
const SIZES: [usize; 2] = [3, 600];

fn fill(connection: &mut Connection, count: usize, ended: usize) {
    let names: Vec<_> = (0..count).map(|field| format!("f{field}")).collect();
    let mut words = vec!["HSET", "hash"];
    words.extend(names.iter().flat_map(|name| [name.as_str(), "1"]));
    let words: Vec<_> = words.into_iter().map(str::as_bytes).collect();
    exchange(
        connection,
        &request(&words),
        format!(":{count}\r\n").as_bytes(),
    );
    let line = format!(
        "HPEXPIRE hash 1 FIELDS {ended} {}",
        names[..ended].join(" ")
    );
    let reply = format!("*{ended}\r\n{}", ":1\r\n".repeat(ended));
    run(connection, &line, reply.as_bytes());
    sleep(ENDED);
}

fn check(ended: impl Fn(usize) -> usize, steps: &[(&str, &str)]) {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let mut connection = server.connect("");
    run(&mut connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    for count in SIZES {
        run(&mut connection, "DEL hash", b":0\r\n");
        fill(&mut connection, count, ended(count));
        let length = format!(":{count}\r\n");
        run(&mut connection, "HLEN hash", length.as_bytes());
        for (line, reply) in steps {
            run(&mut connection, line, reply.as_bytes());
            run(&mut connection, "HLEN hash", length.as_bytes());
        }
        run(&mut connection, "FLUSHALL", OK);
    }
}

#[test]
fn hlen_counts_one_field_that_ended() {
    check(|_| 1, &[]);
}

#[test]
fn hlen_counts_all_fields_but_one_that_ended() {
    check(|count| count - 1, &[]);
}

#[test]
fn hlen_counts_ended_fields_after_reads() {
    let steps = [
        ("HGET hash f0", "$-1\r\n"),
        ("HMGET hash f0 f1", "*2\r\n$-1\r\n$-1\r\n"),
        ("HEXISTS hash f0", ":0\r\n"),
        ("HSTRLEN hash f0", ":0\r\n"),
        ("HTTL hash FIELDS 1 f0", "*1\r\n:-2\r\n"),
        ("HVALS hash", "*1\r\n$1\r\n1\r\n"),
        ("EXISTS hash", ":1\r\n"),
        ("TYPE hash", "+hash\r\n"),
    ];
    check(|count| count - 1, &steps);
}

#[test]
fn hlen_counts_ended_fields_in_a_transaction_and_in_a_script() {
    let server = start_server_with(&["--enable-debug-command", "yes"], &[]);
    let mut connection = server.connect("");
    run(&mut connection, "DEBUG SET-ACTIVE-EXPIRE 0", OK);
    fill(&mut connection, 3, 2);
    let script = "EVAL return{redis.call('HLEN',KEYS[1])} 1 hash";
    run(&mut connection, script, b"*1\r\n:3\r\n");
    run(&mut connection, "MULTI", OK);
    run(&mut connection, "HLEN hash", b"+QUEUED\r\n");
    run(&mut connection, "EXEC", b"*1\r\n:3\r\n");
}
