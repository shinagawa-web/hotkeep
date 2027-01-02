use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_server};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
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

fn expect_order(text: &str, names: &[&str]) {
    let fields = text.lines().filter_map(|line| line.split_once(':'));
    let fields: Vec<_> = fields.map(|(name, _)| name).collect();
    let place = |name: &&str| fields.iter().position(|field| field == name);
    let places: Vec<_> = names.iter().map(place).collect();
    assert!(places.iter().all(Option::is_some), "{places:?}: {text}");
    assert!(places.is_sorted(), "{places:?}: {text}");
}

fn wait_for(connection: &mut Connection, line: &str, is_there: impl Fn(&str) -> bool) -> String {
    let deadline = Instant::now() + LIMIT;
    loop {
        let text = ask(connection, line);
        if is_there(&text) {
            return text;
        }
        assert!(Instant::now() < deadline, "{text}");
        sleep(PAUSE);
    }
}

const NAME: &str = "unexpected_error_replies";

/// Lets a server follow this test, which answers as a primary without keys.
fn lead(connection: &mut Connection) -> TcpStream {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    run(connection, &format!("REPLICAOF 127.0.0.1 {port}"), OK);
    loop {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        while let Some(words) = read_words(&mut reader) {
            let reply: &[u8] = match &*words[0].to_ascii_uppercase() {
                "PING" => b"+PONG\r\n",
                "REPLCONF" => OK,
                "PSYNC" => {
                    let id = "a".repeat(40);
                    let start = format!("+FULLRESYNC {id} 0\r\n$18\r\n");
                    stream.write_all(start.as_bytes()).unwrap();
                    stream.write_all(b"REDIS0011\xff\0\0\0\0\0\0\0\0").unwrap();
                    return stream;
                }
                _ => b"-ERR unknown command\r\n",
            };
            stream.write_all(reply).unwrap();
        }
    }
}

fn read_words(reader: &mut BufReader<TcpStream>) -> Option<Vec<String>> {
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .ok()
        .filter(|length| *length > 0)?;
    let count = line.strip_prefix('*')?.trim_end().parse().ok()?;
    let mut read = || {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let mut word = vec![0; line[1..].trim_end().parse::<usize>().ok()? + 2];
        reader.read_exact(&mut word).ok()?;
        word.truncate(word.len() - 2);
        String::from_utf8(word).ok()
    };
    (0..count).map(|_| read()).collect()
}

#[test]
fn errors_of_commands_of_the_primary_are_unexpected() {
    let server = start_server();
    let connection = &mut server.connect("");
    run(
        connection,
        "INCR",
        b"-ERR wrong number of arguments for 'incr' command\r\n",
    );
    let text = ask(connection, "INFO stats");
    assert_eq!(find(&text, NAME), "0");
    expect_order(
        &text,
        &["tracking_total_prefixes", NAME, "total_error_replies"],
    );
    let mut primary = lead(connection);
    wait_for(connection, "INFO replication", |text| {
        text.contains("master_link_status:up")
    });
    assert_eq!(find(&ask(connection, "INFO stats"), NAME), "0");
    for words in [
        &[&b"SELECT"[..], b"0"][..],
        &[b"SET", b"key", b"text"],
        &[b"INCR", b"key"],
        &[b"LPUSH", b"key", b"value"],
    ] {
        primary.write_all(&request(words)).unwrap();
    }
    wait_for(connection, "INFO stats", |text| find(text, NAME) == "2");
    run(connection, "CONFIG RESETSTAT", OK);
    assert_eq!(find(&ask(connection, "INFO stats"), NAME), "0");
}
