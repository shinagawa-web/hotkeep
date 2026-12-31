use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, OwnServer, bulk, request, run, set, start_server};

const PATIENCE: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(5);

fn load(connection: &mut Connection, name: &str, number: usize) {
    let text = format!(
        "#!lua name={name}\nserver.register_function{{function_name='{name}', \
        callback=function() return {number} end, flags={{'no-writes'}}}}"
    );
    connection.send(&request(&[b"FUNCTION", b"LOAD", text.as_bytes()]));
    connection.expect_reply(&bulk(name.as_bytes()));
}

fn receive_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn wait_for_key(connection: &mut Connection) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        connection.send(&request(&[b"EXISTS", b"key"]));
        if receive_line(connection) == ":1" {
            return;
        }
        assert!(Instant::now() < deadline, "the copy does not arrive");
        sleep(PAUSE);
    }
}

fn follow(replica: &mut Connection, primary: &OwnServer) {
    let line = format!("REPLICAOF 127.0.0.1 {}", primary.port());
    run(replica, &line, OK);
    wait_for_key(replica);
}

#[test]
fn a_new_replica_gets_the_functions_of_its_primary() {
    let [primary, replica] = [start_server(), start_server()];
    let mut writer = primary.connect("primary: ");
    let mut reader = replica.connect("replica: ");
    load(&mut writer, "seven", 7);
    load(&mut writer, "eight", 8);
    set(&mut writer, b"key", b"value");
    load(&mut reader, "old", 1);
    follow(&mut reader, &primary);
    run(&mut reader, "FCALL_RO seven 0", b":7\r\n");
    run(&mut reader, "FCALL_RO eight 0", b":8\r\n");
    run(
        &mut reader,
        "FCALL_RO old 0",
        b"-ERR Function not found\r\n",
    );
}
