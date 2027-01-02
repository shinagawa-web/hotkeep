use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::ops::RangeInclusive;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OwnServer, free_port, request, start_server_with};

const LONGEST_WAIT: Duration = Duration::from_secs(15);
const PAUSE: Duration = Duration::from_millis(5);
const PONG: u8 = 0;
const PING: u8 = 1;
const MEET: u8 = 2;
const ASK_VOTE: u8 = 4;
const ASK_VOTE_BY_HAND: u8 = 5;
const VOTE: u8 = 6;
const KIND_AT: usize = 4;

#[derive(Clone, Copy)]
struct Told {
    id: u8,
    primary: Option<u8>,
    epoch: u64,
    slots: (usize, usize),
}

const PRIMARY: Told = Told {
    id: 1,
    primary: None,
    epoch: 2,
    slots: (0, 4095),
};
const OTHER_PRIMARY: Told = Told {
    id: 2,
    primary: None,
    epoch: 3,
    slots: (4096, 8191),
};
const REPLICA: Told = Told {
    id: 3,
    primary: Some(PRIMARY.id),
    ..PRIMARY
};
const SECOND_REPLICA: Told = Told { id: 4, ..REPLICA };
const ALL: [Told; 4] = [PRIMARY, OTHER_PRIMARY, REPLICA, SECOND_REPLICA];

struct Voter {
    server: OwnServer,
    connection: Connection,
    listener: TcpListener,
    letters: Option<BufReader<TcpStream>>,
}

fn receive(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let line = String::from_utf8(line).unwrap();
    let line = line.trim_end();
    let Some(length) = line.strip_prefix('$') else {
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

#[track_caller]
fn wait_until(mut is_done: impl FnMut() -> bool) {
    let deadline = Instant::now() + LONGEST_WAIT;
    while !is_done() {
        assert!(Instant::now() < deadline, "it takes too long");
        sleep(PAUSE);
    }
}

fn mark(slots: RangeInclusive<usize>) -> [u8; 2048] {
    let mut bits = [0; 2048];
    for slot in slots {
        bits[slot / 8] |= 1 << (slot % 8);
    }
    bits
}

fn write_place(port: u16) -> Vec<u8> {
    let mut bytes = Ipv4Addr::LOCALHOST.to_ipv6_mapped().octets().to_vec();
    bytes.extend(port.to_be_bytes());
    bytes.extend(port.to_be_bytes());
    bytes
}

fn read_length(letters: &mut impl BufRead) -> Option<usize> {
    let mut line = String::new();
    letters.read_line(&mut line).ok()?;
    line.trim_end().get(1..)?.parse().ok()
}

fn read_letter(letters: &mut impl BufRead) -> Option<Vec<u8>> {
    let mut last = Vec::new();
    for _ in 0..read_length(letters)? {
        last = vec![0; read_length(letters)? + 2];
        letters.read_exact(&mut last).ok()?;
    }
    Some(last)
}

impl Told {
    fn write(&self, kind: u8, current_epoch: u64, port: u16, down: Option<u8>) -> Vec<u8> {
        let primary = self.primary.unwrap_or(self.id);
        let mut bytes = b"HKC4".to_vec();
        bytes.push(kind);
        bytes.extend([self.id; 20]);
        bytes.extend(write_place(port));
        bytes.push(self.primary.is_some().into());
        bytes.extend([primary; 20]);
        bytes.extend([primary; 20]);
        bytes.extend([0; 16]);
        bytes.extend(self.epoch.to_be_bytes());
        bytes.extend(current_epoch.to_be_bytes());
        bytes.extend(mark(self.slots.0..=self.slots.1));
        bytes.extend([0; 2]);
        bytes.extend(u32::from(down.is_some()).to_be_bytes());
        if let Some(id) = down {
            bytes.extend([id; 20]);
            bytes.extend(write_place(port));
            bytes.push(1);
        }
        bytes
    }
}

impl Voter {
    fn start() -> Voter {
        let port = free_port().unwrap().to_string();
        let mut arguments = vec!["--cluster-enabled", "yes", "--cluster-port", &port];
        arguments.extend(["--cluster-config-file", "nodes.conf"]);
        arguments.extend(["--cluster-node-timeout", "60000"]);
        let server = start_server_with(&arguments, &[]);
        let connection = server.connect("voter: ");
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut voter = Voter {
            server,
            connection,
            listener,
            letters: None,
        };
        voter.check("CLUSTER ADDSLOTSRANGE 8192 16383", "+OK");
        voter.check("CLUSTER SET-CONFIG-EPOCH 1", "+OK");
        voter
    }

    fn start_among_others() -> Option<Voter> {
        let mut voter = Voter::start();
        (!voter.is_valkey()).then_some(())?;
        for member in ALL {
            voter.tell(member, MEET, 0, None);
            voter.receive_until_pong();
        }
        voter.check_size();
        Some(voter)
    }

    fn check(&mut self, line: &str, reply: &str) {
        assert_eq!(ask(&mut self.connection, line), reply, "{line}");
    }

    fn check_size(&mut self) {
        let text = ask(&mut self.connection, "CLUSTER INFO");
        assert!(text.contains("cluster_known_nodes:5"), "{text}");
        assert!(text.contains("cluster_size:3"), "{text}");
    }

    fn is_valkey(&mut self) -> bool {
        ask(&mut self.connection, "INFO server").contains("server_name:valkey")
    }

    fn tell(&mut self, member: Told, kind: u8, current_epoch: u64, down: Option<u8>) {
        let port = self.listener.local_addr().unwrap().port();
        let message = member.write(kind, current_epoch, port, down);
        self.connection
            .send(&request(&[b"HOTKEEPMESSAGE", &message]));
    }

    fn accept(&mut self) {
        wait_until(|| {
            self.letters = self.listener.accept().ok().map(|(stream, _)| {
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(LONGEST_WAIT)).unwrap();
                BufReader::new(stream)
            });
            self.letters.is_some()
        });
    }

    fn receive_kind(&mut self) -> u8 {
        loop {
            if let Some(letter) = self.letters.as_mut().and_then(read_letter) {
                return letter[KIND_AT];
            }
            self.accept();
        }
    }

    fn receive_until_pong(&mut self) -> Vec<u8> {
        let mut kinds = vec![self.receive_kind()];
        while !kinds.contains(&PONG) {
            kinds.push(self.receive_kind());
        }
        kinds
    }

    fn votes_for(&mut self, member: Told, kind: u8, epoch: u64) -> bool {
        self.tell(member, kind, epoch, None);
        self.tell(member, PING, epoch, None);
        self.receive_until_pong().contains(&VOTE)
    }

    fn start_again(&mut self) {
        self.server.start_again();
        self.connection = self.server.connect("voter again: ");
    }

    fn lose_the_primary(&mut self) {
        self.start_again();
        self.tell(OTHER_PRIMARY, PING, 0, Some(PRIMARY.id));
        self.receive_until_pong();
        wait_until(|| self.has_lost_the_primary());
    }

    fn has_lost_the_primary(&mut self) -> bool {
        ask(&mut self.connection, "CLUSTER NODES").contains(" master,fail ")
    }
}

#[test]
fn a_server_votes_once_in_an_epoch() {
    let Some(mut voter) = Voter::start_among_others() else {
        return;
    };
    assert!(voter.votes_for(REPLICA, ASK_VOTE_BY_HAND, 5));
    assert!(!voter.votes_for(SECOND_REPLICA, ASK_VOTE_BY_HAND, 5));
    assert!(voter.votes_for(SECOND_REPLICA, ASK_VOTE_BY_HAND, 6));
}

#[test]
fn a_replica_of_a_living_primary_gets_a_vote_only_by_hand() {
    let Some(mut voter) = Voter::start_among_others() else {
        return;
    };
    assert!(!voter.votes_for(REPLICA, ASK_VOTE, 5));
    assert!(voter.votes_for(REPLICA, ASK_VOTE_BY_HAND, 5));
}

#[test]
fn a_second_vote_for_a_lost_primary_has_to_wait() {
    let Some(mut voter) = Voter::start_among_others() else {
        return;
    };
    voter.lose_the_primary();
    assert!(voter.votes_for(REPLICA, ASK_VOTE, 5));
    assert!(!voter.votes_for(SECOND_REPLICA, ASK_VOTE, 6));
    assert!(voter.has_lost_the_primary());
    assert!(voter.votes_for(SECOND_REPLICA, ASK_VOTE_BY_HAND, 6));
}

#[test]
fn an_old_claim_of_slots_gets_no_vote() {
    let Some(mut voter) = Voter::start_among_others() else {
        return;
    };
    let old = Told {
        epoch: PRIMARY.epoch - 1,
        ..REPLICA
    };
    assert!(!voter.votes_for(old, ASK_VOTE_BY_HAND, 5));
    assert!(voter.votes_for(REPLICA, ASK_VOTE_BY_HAND, 5));
}

#[test]
fn a_vote_is_known_after_a_restart() {
    let Some(mut voter) = Voter::start_among_others() else {
        return;
    };
    assert!(voter.votes_for(REPLICA, ASK_VOTE_BY_HAND, 5));
    voter.start_again();
    assert!(!voter.votes_for(SECOND_REPLICA, ASK_VOTE_BY_HAND, 5));
    assert!(voter.votes_for(SECOND_REPLICA, ASK_VOTE_BY_HAND, 6));
}
