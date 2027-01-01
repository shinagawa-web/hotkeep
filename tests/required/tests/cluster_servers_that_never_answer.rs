use std::net::{Ipv4Addr, TcpListener};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, request, start_cluster};

const LONGEST_WAIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(50);
const MEET: u8 = 2;
const FALSE_SERVERS: u16 = 40;
const CLOSED_PORT: u16 = 1;
const TEXTS: usize = 100;
const TEXT_LENGTH: usize = 1 << 20;
const MOST_GROWTH: usize = 16 << 20;
const MOST_IN_A_LINK: usize = 64 << 20;

fn ask(connection: &mut Connection, words: &[&[u8]]) -> String {
    connection.send(&request(words));
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let line = String::from_utf8(line).unwrap();
    let Some(length) = line.strip_prefix('$') else {
        return line;
    };
    let text = connection.receive_exactly(length.trim_end().parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap()
}

fn count_nodes(connection: &mut Connection) -> usize {
    let nodes = ask(connection, &[b"CLUSTER", b"NODES"]);
    nodes.trim_end().lines().count()
}

fn find_memory(connection: &mut Connection) -> usize {
    let text = ask(connection, &[b"INFO", b"memory"]);
    let mut lines = text.lines();
    let used = lines.find_map(|line| line.strip_prefix("used_memory:"));
    used.unwrap().parse().unwrap()
}

fn is_valkey(connection: &mut Connection) -> bool {
    ask(connection, &[b"INFO", b"server"]).contains("server_name:valkey")
}

fn write_meeting(number: u16, address: Ipv4Addr, port: u16) -> Vec<u8> {
    let id = number.to_be_bytes().repeat(10);
    let mut bytes = b"HKC4".to_vec();
    bytes.push(MEET);
    bytes.extend(&id);
    bytes.extend(address.to_ipv6_mapped().octets());
    bytes.extend(port.to_be_bytes());
    bytes.extend(port.to_be_bytes());
    bytes.push(0);
    bytes.extend(&id);
    bytes.extend(&id);
    bytes.extend([0; 32]);
    bytes.extend([0; 2048]);
    bytes.extend([0; 6]);
    bytes
}

fn connect_all(servers: &[OwnServer]) -> Vec<Connection> {
    let connections = servers.iter().map(|server| server.connect("cluster: "));
    connections.collect()
}

#[test]
fn servers_that_never_answer_are_removed_and_told_to_nobody() {
    let servers = start_cluster(2);
    let mut connections = connect_all(&servers);
    let [first, second] = &mut connections[..] else {
        unreachable!()
    };
    let start = find_memory(first);
    let knows_letters = !is_valkey(first);
    for number in 1..=FALSE_SERVERS {
        let [high, low] = number.to_be_bytes();
        let address = Ipv4Addr::new(127, 1, high, low);
        let letter = write_meeting(number, address, CLOSED_PORT);
        if knows_letters {
            first.send(&request(&[b"HOTKEEPMESSAGE", &letter]));
        }
    }
    let deadline = Instant::now() + LONGEST_WAIT;
    while count_nodes(first) > 2 || find_memory(first) > start + MOST_GROWTH {
        assert_eq!(count_nodes(second), 2);
        assert!(Instant::now() < deadline, "the false servers stay");
        sleep(PAUSE);
    }
    assert_eq!(count_nodes(second), 2);
}

#[test]
fn a_server_that_reads_nothing_holds_little_memory() {
    let servers = start_cluster(1);
    let connection = &mut connect_all(&servers)[0];
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let start = find_memory(connection);
    if !is_valkey(connection) {
        let letter = write_meeting(1, Ipv4Addr::LOCALHOST, port);
        connection.send(&request(&[b"HOTKEEPMESSAGE", &letter]));
        assert_eq!(count_nodes(connection), 2);
    }
    let text = vec![b'x'; TEXT_LENGTH];
    for _ in 0..TEXTS {
        assert_eq!(ask(connection, &[b"PUBLISH", b"news", &text]), ":0\r\n");
    }
    let held = find_memory(connection).saturating_sub(start);
    assert!(held < MOST_IN_A_LINK, "{held} bytes are held");
}
