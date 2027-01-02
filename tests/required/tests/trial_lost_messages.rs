use std::thread::scope;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const PONG: &[u8] = b"+PONG\r\n";
const TOLD: &str = ">2\r\n$10\r\ninvalidate\r\n*1\r\n$3\r\nkey\r\n";
const STEPS: [(&str, &str, &str); 32] = [
        ("SET key 1", "GET key", "SET key 2"),
        ("SET key 1", "GET key", "SET key 1"),
        ("SET key 1", "STRLEN key", "APPEND key 1"),
        ("SET key 1", "TTL key", "EXPIRE key 100"),
        ("SET key 1 EX 100", "PTTL key", "PERSIST key"),
        ("SET key 1", "EXISTS key", "DEL key"),
        ("SET key 1", "TYPE key", "UNLINK key"),
        ("SET key 1", "MGET key", "EXPIRE key -1"),
        ("SET key 1", "GET key", "RENAME key new"),
        ("SET new 1", "GET key", "RENAME new key"),
        ("SET new 1", "GET key", "COPY new key"),
        ("SET key 1", "GET key", "MOVE key 1"),
        ("SET key 1", "GETRANGE key 0 1", "SETRANGE key 1 1"),
        ("SET key 1", "GETBIT key 1", "SETBIT key 1 1"),
        ("SET key 1", "GET key", "GETEX key EX 100"),
        ("SET key 1", "GET key", "GETDEL key"),
        ("PING", "GET key", "SET key 1"),
        ("PING", "GET key", "INCR key"),
        ("PING", "EXISTS key", "PFADD key a"),
        ("HSET key a 1", "HGET key a", "HSET key b 1"),
        ("HSET key a 1", "HGETALL key", "HDEL key a"),
        ("HSET key a 1", "HGETALL key", "HEXPIRE key 100 FIELDS 1 a"),
        ("RPUSH key a", "LRANGE key 0 -1", "LPOP key"),
        ("RPUSH key a", "LLEN key", "LMOVE key other LEFT LEFT"),
        ("RPUSH key a", "LINDEX key 0", "LSET key 0 b"),
        ("SADD key a", "SMEMBERS key", "SADD key b"),
        ("SADD key a", "SISMEMBER key a", "SMOVE key other a"),
        ("ZADD key 1 a", "ZSCORE key a", "ZINCRBY key 1 a"),
        ("ZADD key 1 a", "ZRANGE key 0 -1", "ZPOPMIN key"),
        ("SADD other a", "SCARD key", "SUNIONSTORE key other"),
        ("XADD key 1-1 a 1", "XLEN key", "XADD key 2-1 a 1"),
        ("GEOADD key 1 1 a", "GEOPOS key a", "GEOADD key 2 2 a"),
];

fn ask(connection: &mut Connection, lines: &[&str]) -> String {
    let requests = lines.iter().chain(&["PING"]).map(|line| {
        let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
        request(&words)
    });
    connection.send(&requests.collect::<Vec<_>>().concat());
    let mut received = Vec::new();
    while !received.ends_with(PONG) {
        received.extend(connection.receive_exactly(1));
    }
    String::from_utf8_lossy(&received).into()
}

fn run_steps(number: usize, pass: usize) {
    let server = start_server();
    let start = Instant::now();
    let mut other = server.connect("other: ");
    let mut keeper = server.connect("keeper: ");
    ask(&mut keeper, &["HELLO 3"]);
    run(&mut keeper, "CLIENT TRACKING ON", OK);
    for (step, (before, read, change)) in STEPS.into_iter().enumerate() {
        ask(&mut other, &["FLUSHALL", before]);
        keeper.expect_reply(b">2\r\n$10\r\ninvalidate\r\n_\r\n");
        let seen = ask(&mut keeper, &[read]);
        let changed = ask(&mut other, &[change]);
        let mut received = Vec::new();
        let waiting = Instant::now();
        while received.len() < TOLD.len() && waiting.elapsed() < Duration::from_secs(3) {
            received.extend(keeper.receive_for(Duration::from_millis(1)).0);
        }
        if received != TOLD.as_bytes() {
            let info = ask(&mut other, &["INFO", "CLIENT LIST"]);
            let shown = info.lines().filter(|line| {
                line.contains("tracking") || line.contains("id=") || line.contains("expired")
            });
            let shown: Vec<_> = shown.collect();
            let late = ask(&mut keeper, &["CLIENT TRACKINGINFO"]);
            panic!(
                "thread {number}, pass {pass}, step {step} after {:?}, {change}: read {seen:?}, \
                 changed {changed:?}, received {:?}\n{shown:#?}\nlater {late:?}",
                start.elapsed(),
                String::from_utf8_lossy(&received)
            );
        }
        ask(&mut other, &[change, "SET key 1", "SET key 2"]);
        run(&mut keeper, "PING", PONG);
    }
}

#[test]
fn messages_arrive() {
    let end = Instant::now() + Duration::from_secs(45);
    let run_passes = |number| {
        let mut passes = 0;
        while Instant::now() < end {
            run_steps(number, passes);
            passes += 1;
        }
        passes
    };
    scope(|scope| {
        let threads: Vec<_> = (0..12)
            .map(|number| scope.spawn(move || run_passes(number)))
            .collect();
        let ends: Vec<_> = threads.into_iter().map(|thread| thread.join()).collect();
        let passes: usize = ends.iter().flatten().sum();
        let failed = ends.iter().filter(|end| end.is_err()).count();
        println!("passes: {passes}, failed threads: {failed}");
        assert_eq!(failed, 0);
    });
}
