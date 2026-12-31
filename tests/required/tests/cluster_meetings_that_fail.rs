use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, free_port, request, run, start_server_with};

const LONGEST_MEETING: Duration = Duration::from_secs(8);
const PAUSE: Duration = Duration::from_millis(10);

fn count_nodes(connection: &mut Connection) -> usize {
    connection.send(&request(&[b"CLUSTER", b"NODES"]));
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&length[1..]).unwrap().trim_end();
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap().trim_end().lines().count()
}

#[test]
fn a_meeting_without_an_answer_ends_after_the_node_timeout() {
    let bus_port = free_port().unwrap().to_string();
    let server = start_server_with(
        &[
            "--cluster-enabled",
            "yes",
            "--cluster-port",
            &bus_port,
            "--cluster-node-timeout",
            "1500",
        ],
        &[],
    );
    let mut connection = server.connect("");
    let port = free_port().unwrap();
    run(
        &mut connection,
        &format!("CLUSTER MEET 127.0.0.1 {port}"),
        OK,
    );
    let start = Instant::now();
    assert_eq!(count_nodes(&mut connection), 2);
    while count_nodes(&mut connection) > 1 {
        assert!(start.elapsed() < LONGEST_MEETING, "the meeting never ends");
        sleep(PAUSE);
    }
}
