use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, exchange, request, run, start_cluster};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(200);
const TRIES: usize = 5;
const DOWN: &[u8] = b"-CLUSTERDOWN The cluster is down\r\n";
const LONG: &str = "redis.call('SET', KEYS[1] .. '', '1') local start = os.clock() \
    while os.clock() - start < tonumber(ARGV[1]) \
    and redis.call('PUBSUB', 'NUMSUB', 'end')[2] == 0 do end \
    return redis.call('GET', KEYS[1])";
const SHORT: &str = "redis.call('GET', KEYS[1]) return redis.call('SET', KEYS[1] .. '', ARGV[1])";

fn eval(script: &str, key: &str, value: &str) -> Vec<u8> {
    let words = ["EVAL", script, "1", key, value];
    request(&words.map(str::as_bytes))
}

fn receive_line(connection: &mut Connection) -> Vec<u8> {
    let mut line = connection.receive_exactly_within(1, LONGEST_WAIT);
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    line
}

fn is_down(server: &OwnServer) -> bool {
    let mut connection = server.connect("state: ");
    connection.send(&request(&[b"CLUSTER", b"INFO"]));
    receive_line(&mut connection);
    receive_line(&mut connection) == b"cluster_state:fail\r\n"
}

// The long script sees the subscription and ends, before it has used all of its time.
fn end_when_down(server: &OwnServer) -> Connection {
    let start = Instant::now();
    while !is_down(server) {
        assert!(start.elapsed() < LONGEST_WAIT, "the cluster is not down");
        sleep(PAUSE);
    }
    let mut end = server.connect("end: ");
    let reply = b"*3\r\n$9\r\nsubscribe\r\n$3\r\nend\r\n:1\r\n";
    exchange(&mut end, &request(&[b"SUBSCRIBE", b"end"]), reply);
    end
}

fn run_beside_a_long_script(time: &str, pauses: bool) -> Vec<u8> {
    let servers = start_cluster(3);
    let mut long = servers[2].connect("long: ");
    run(&mut long, "CONFIG SET busy-reply-threshold 0", OK);
    for _ in 0..2 {
        exchange(&mut long, &eval(LONG, "foo", "0"), b"$1\r\n1\r\n");
        exchange(&mut long, &eval(SHORT, "{a}1", "1"), OK);
    }
    long.send(&eval(LONG, "foo", time));
    sleep(PAUSE);
    let mut short = servers[2].connect("short: ");
    short.send(&request(&[b"PING"]));
    short.expect_reply_within(b"+PONG\r\n", LONGEST_WAIT);
    for server in &servers[..2] {
        if pauses {
            server.pause();
        }
    }
    short.send(&eval(SHORT, "{a}1", "2"));
    let _end = pauses.then(|| end_when_down(&servers[2]));
    long.expect_reply_within(b"$1\r\n1\r\n", LONGEST_WAIT);
    receive_line(&mut short)
}

#[test]
fn a_script_that_waited_until_the_cluster_was_down_runs_or_is_refused() {
    let start = Instant::now();
    while start.elapsed() < LONGEST_WAIT {
        let reply = run_beside_a_long_script("3.5", true);
        if reply == DOWN {
            return;
        }
        assert_eq!(reply, OK);
    }
}

#[test]
fn a_script_that_waited_in_a_cluster_that_is_up_runs() {
    let runs = || run_beside_a_long_script("0.5", false) == OK;
    assert!((0..TRIES).any(|_| runs()), "it is refused each time");
}
