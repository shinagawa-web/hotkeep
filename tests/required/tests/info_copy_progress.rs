use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const UNKNOWN: &[u8] = b"-ERR unknown command 'HOTKEEP.FOLLOW', with args beginning with: \r\n";
const ID: &str = "0123456789012345678901234567890123456789";
const SIZE: usize = 60_000;
const VALUES: usize = 50;
const HALF: usize = 1_500_000;

fn information(connection: &mut Connection) -> String {
    connection.send(&request(&[b"INFO", b"everything"]));
    let mut start = String::new();
    while !start.ends_with("\r\n") {
        start.push(connection.receive_exactly(1)[0].into());
    }
    let length = start.trim_end().strip_prefix('$').expect(&start);
    let text = connection.receive_exactly(length.parse().unwrap());
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn find<'a>(text: &'a str, name: &str) -> &'a str {
    let mut fields = text.lines().filter_map(|line| line.split_once(':'));
    let found = fields.find(|(field, _)| *field == name);
    found.unwrap_or_else(|| panic!("no {name} in {text}")).1
}

fn number(text: &str, name: &str) -> i64 {
    find(text, name).parse().unwrap()
}

fn wait_for(connection: &mut Connection, is_done: impl Fn(&str) -> bool) -> String {
    let deadline = Instant::now() + LIMIT;
    loop {
        let text = information(connection);
        if is_done(&text) {
            return text;
        }
        assert!(Instant::now() < deadline, "it does not happen: {text}");
        sleep(PAUSE);
    }
}

fn read_request(stream: &mut BufReader<TcpStream>) -> Option<String> {
    let mut line = String::new();
    stream.read_line(&mut line).ok()?;
    let count: usize = line.strip_prefix('*')?.trim_end().parse().ok()?;
    let mut lines = vec![String::new(); 2 * count];
    for line in &mut lines {
        stream.read_line(line).ok()?;
    }
    Some(lines[1].trim_end().into())
}

fn lead_to_psync(stream: TcpStream) -> Option<TcpStream> {
    let mut stream = BufReader::new(stream);
    loop {
        let name = read_request(&mut stream)?;
        let reply = match name.as_str() {
            "PSYNC" => return Some(stream.into_inner()),
            "HOTKEEP.FOLLOW" => UNKNOWN,
            _ => OK,
        };
        stream.get_mut().write_all(reply).ok()?;
    }
}

fn write_file() -> Vec<u8> {
    let mut file = b"REDIS0009\xfe\x00".to_vec();
    for number in 0..VALUES {
        file.extend([0, 3]);
        file.extend(format!("{number:03}").as_bytes());
        file.push(0x80);
        file.extend((SIZE as u32).to_be_bytes());
        file.extend(vec![b'x'; SIZE]);
    }
    file.push(0xff);
    file.extend([0; 8]);
    file
}

#[test]
fn a_copy_is_followed_by_its_bytes() {
    let server = start_server();
    let connection = &mut server.connect("");
    let is_valkey = information(connection).contains("server_name:valkey");
    if is_valkey {
        run(connection, "CONFIG SET repl-diskless-load disabled", OK);
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    run(connection, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
    let text = information(connection);
    assert_eq!(number(&text, "last_successful_sync_duration_ms"), -1);
    assert!(!text.contains("master_sync_total_bytes"), "{text}");
    let mut primary = listener
        .incoming()
        .find_map(|stream| lead_to_psync(stream.unwrap()))
        .unwrap();
    let file = write_file();
    let head = format!("+FULLRESYNC {ID} 7\r\n${}\r\n", file.len());
    primary.write_all(head.as_bytes()).unwrap();
    let whole = file.len() as i64;
    let has_total = |text: &str| text.contains(&format!("master_sync_total_bytes:{whole}\r\n"));
    let text = wait_for(connection, has_total);
    assert_eq!(number(&text, "master_sync_read_bytes"), 0);
    assert_eq!(number(&text, "master_sync_left_bytes"), whole);
    assert_eq!(find(&text, "master_sync_perc"), "0.00");
    primary.write_all(&file[..HALF]).unwrap();
    let half = format!("master_sync_read_bytes:{HALF}\r\n");
    let text = wait_for(connection, |text| text.contains(&half));
    assert_eq!(number(&text, "master_sync_left_bytes"), whole - HALF as i64);
    let percent = format!("{:.2}", HALF as f64 * 100.0 / whole as f64);
    assert_eq!(find(&text, "master_sync_perc"), percent);
    assert!(
        number(&text, "master_sync_last_io_seconds_ago") <= 1,
        "{text}"
    );
    wait_for(connection, |text| {
        number(text, "master_sync_last_io_seconds_ago") >= 2
    });
    primary.write_all(&file[HALF..]).unwrap();
    let is_up = |text: &str| text.contains("master_link_status:up");
    let text = wait_for(connection, is_up);
    let took = number(&text, "last_successful_sync_duration_ms");
    assert!((1500..20_000).contains(&took), "{text}");
    assert!(!text.contains("master_sync_total_bytes"), "{text}");
}

#[test]
fn loading_is_followed_by_its_bytes() {
    let server = start_server();
    let connection = &mut server.connect("");
    if information(connection).contains("server_name:valkey") {
        run(connection, "CONFIG SET repl-diskless-load disabled", OK);
        let more = "CONFIG SET loading-process-events-interval-bytes 1024";
        run(connection, more, OK);
    }
    run(connection, "CONFIG SET key-load-delay 20000", OK);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    run(connection, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
    let mut primary = listener
        .incoming()
        .find_map(|stream| lead_to_psync(stream.unwrap()))
        .unwrap();
    let file = write_file();
    let head = format!("+FULLRESYNC {ID} 7\r\n${}\r\n", file.len());
    primary.write_all(head.as_bytes()).unwrap();
    primary.write_all(&file).unwrap();
    let is_partly = |text: &str| {
        text.contains("loading_loaded_bytes:") && number(text, "loading_loaded_bytes") > 0
    };
    let text = wait_for(connection, is_partly);
    let whole = file.len() as i64;
    assert_eq!(number(&text, "loading"), 1);
    assert!(number(&text, "loading_start_time") > 0);
    assert_eq!(number(&text, "loading_total_bytes"), whole);
    let loaded = number(&text, "loading_loaded_bytes");
    assert!((1..=whole).contains(&loaded), "{text}");
    let percent = format!("{:.2}", loaded as f64 * 100.0 / whole as f64);
    assert_eq!(find(&text, "loading_loaded_perc"), percent);
    assert!(
        (0..60).contains(&number(&text, "loading_eta_seconds")),
        "{text}"
    );
}

#[test]
fn a_silent_replica_lags() {
    let server = start_server();
    let connection = &mut server.connect("");
    let mut replica = server.connect("replica: ");
    replica.send(&request(&[b"PSYNC", b"?", b"-1"]));
    replica.expect_reply(b"+FULLRESYNC ");
    wait_for(connection, |text| text.contains("state=online"));
    let confirmed = request(&[b"REPLCONF", b"ACK", b"1"]);
    let lag = |text: &str| -> i64 {
        let line = find(text, "slave0");
        let (_, rest) = line.split_once("lag=").unwrap();
        rest.split(',').next().unwrap().parse().unwrap()
    };
    for _ in 0..2 {
        replica.send(&confirmed);
        wait_for(connection, |text| lag(text) <= 1);
        wait_for(connection, |text| lag(text) >= 2);
    }
}

#[test]
fn a_copy_of_unknown_length() {
    let servers = [start_server(), start_server()];
    let [primary, replica] = &mut [0, 1].map(|number: usize| servers[number].connect(""));
    for number in 0..VALUES {
        let key = number.to_string();
        let value: Vec<_> = (0..SIZE)
            .map(|place| ((place * place) >> 7) as u8)
            .collect();
        primary.send(&request(&[b"SET", key.as_bytes(), &value]));
        primary.expect_reply(OK);
    }
    if information(replica).contains("server_name:valkey") {
        let more = "CONFIG SET loading-process-events-interval-bytes 1024";
        run(replica, more, OK);
    }
    run(replica, "CONFIG SET key-load-delay 20000", OK);
    let port = servers[0].port();
    run(replica, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
    let is_partly = |text: &str| {
        let fields = ["loading_loaded_bytes:", "master_sync_perc:"];
        let are_there = fields.iter().all(|field| text.contains(field));
        are_there && number(text, "loading_loaded_bytes") > 0
    };
    let text = wait_for(replica, is_partly);
    assert_eq!(number(&text, "loading_total_bytes"), 0);
    assert_eq!(number(&text, "master_sync_total_bytes"), 0);
    assert_eq!(number(&text, "master_sync_left_bytes"), 0);
    assert_eq!(find(&text, "master_sync_perc"), "0.00");
    let is_up = |text: &str| text.contains("master_link_status:up");
    let text = wait_for(replica, is_up);
    assert!(
        number(&text, "last_successful_sync_duration_ms") > 0,
        "{text}"
    );
}
