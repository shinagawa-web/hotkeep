use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(5);
const SCRIPT_TIME: &str = "1500";
const BUSY_SLOT: &str = "5061";
const LATER_SLOT: &str = "12182";
const LONG_SCRIPT: &str = "redis.call('GET', KEYS[1]) \
    local stop = os.clock() + ARGV[1] / 1000 \
    while os.clock() < stop do end \
    return 1";

struct Member {
    server: OwnServer,
    connection: Connection,
    bus_port: u16,
    id: String,
}

fn receive(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly_within(1, LONGEST_WAIT));
    }
    let line = String::from_utf8(line).unwrap();
    let line = line.trim_end();
    let Some(length) = line.strip_prefix('$').filter(|length| *length != "-1") else {
        return line.into();
    };
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap().trim_end().into()
}

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    receive(connection)
}

fn wait_until(mut is_done: impl FnMut() -> bool) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while !is_done() {
        assert!(Instant::now() < deadline, "it takes too long");
        sleep(PAUSE);
    }
}

impl Member {
    fn start() -> Member {
        let bus_port = free_port().unwrap();
        let port = bus_port.to_string();
        let mut arguments = vec!["--cluster-enabled", "yes", "--cluster-port", &port];
        arguments.extend(["--cluster-config-file", "nodes.conf"]);
        arguments.extend(["--cluster-node-timeout", "8000"]);
        let server = start_server_with(&arguments, &[]);
        let mut connection = server.connect("member: ");
        let id = ask(&mut connection, "CLUSTER MYID");
        Member {
            server,
            connection,
            bus_port,
            id,
        }
    }

    fn check(&mut self, line: &str, reply: &str) {
        assert_eq!(ask(&mut self.connection, line), reply, "{line}");
    }

    fn wait_for(&mut self, line: &str, part: &str) {
        wait_until(|| ask(&mut self.connection, line).contains(part));
    }

    fn wait_for_members(&mut self, count: usize) {
        wait_until(|| {
            let nodes = ask(&mut self.connection, "CLUSTER NODES");
            nodes.matches('@').count() == count && !nodes.contains("handshake")
        });
    }

    fn owns(&mut self, id: &str, slot: &str) -> bool {
        let nodes = ask(&mut self.connection, "CLUSTER NODES");
        let line = nodes.lines().find(|line| line.starts_with(id)).unwrap();
        line.split(' ').skip(8).any(|range| range == slot)
    }
}

fn create() -> [Member; 2] {
    let mut members = [(); 2].map(|()| Member::start());
    for (number, member) in members.iter_mut().enumerate() {
        let line = format!("CLUSTER SET-CONFIG-EPOCH {}", number + 1);
        member.check(&line, "+OK");
        member.check("CONFIG SET busy-reply-threshold 60000", "+OK");
    }
    let [source, target] = &mut members;
    source.check("CLUSTER ADDSLOTSRANGE 0 16383", "+OK");
    let (port, bus_port) = (target.server.port(), target.bus_port);
    source.check(&format!("CLUSTER MEET 127.0.0.1 {port} {bus_port}"), "+OK");
    for member in [&mut *source, &mut *target] {
        member.wait_for_members(2);
        member.wait_for("CLUSTER INFO", "cluster_state:ok");
        member.wait_for("CLUSTER INFO", "cluster_slots_ok:16384");
    }
    members
}

#[test]
fn a_key_of_a_slot_that_is_just_given_away_is_never_without_an_owner() {
    let [mut source, mut target] = create();
    source.check("SET bar here", "+OK");
    for slot in [BUSY_SLOT, LATER_SLOT] {
        let line = format!("CLUSTER SETSLOT {slot} IMPORTING {}", source.id);
        target.check(&line, "+OK");
        let line = format!("CLUSTER SETSLOT {slot} MIGRATING {}", target.id);
        source.check(&line, "+OK");
    }
    let place = format!("127.0.0.1:{}", target.server.port());
    source.check("GET foo", &format!("-ASK {LATER_SLOT} {place}"));
    let mut script = source.server.connect("script: ");
    let words = ["EVAL", LONG_SCRIPT, "1", "bar", SCRIPT_TIME];
    script.send(&request(&words.map(str::as_bytes)));
    sleep(Duration::from_millis(100));
    for slot in [BUSY_SLOT, LATER_SLOT] {
        let line = format!("CLUSTER SETSLOT {slot} NODE {}", target.id);
        target.check(&line, "+OK");
    }
    let id = target.id.clone();
    wait_until(|| source.owns(&id, LATER_SLOT));
    source.check("GET foo", &format!("-MOVED {LATER_SLOT} {place}"));
    assert_eq!(receive(&mut script), ":1");
}
