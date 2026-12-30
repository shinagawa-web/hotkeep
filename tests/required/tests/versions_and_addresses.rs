use std::net::SocketAddr;
use support::{Connection, bulk, on_connection, on_connections, request, run};

fn read_text(connection: &mut Connection, words: &[&[u8]]) -> String {
    connection.send(&request(words));
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let line = String::from_utf8(line).unwrap();
    let length = line[1..].trim_end().parse().unwrap();
    let text = connection.receive_exactly(length);
    connection.expect_reply(b"\r\n");
    String::from_utf8(text).unwrap()
}

fn find_address(client: &str) -> SocketAddr {
    let mut fields = client.split(' ');
    let address = fields.find_map(|field| field.strip_prefix("addr="));
    address.expect(client).parse().unwrap()
}

#[test]
fn info_has_the_version_of_redis() {
    on_connection(|connection| {
        for words in [&[b"INFO".as_slice()][..], &[b"INFO", b"server"]] {
            let text = read_text(connection, words);
            assert!(text.contains("\r\nredis_version:7.2.4\r\n"), "{text}");
        }
    });
}

#[test]
fn scripts_have_the_version_of_redis() {
    on_connection(|connection| {
        let version = request(&[b"EVAL", b"return redis.REDIS_VERSION", b"0"]);
        connection.send(&version);
        connection.expect_reply(&bulk(b"7.2.4"));
        let number = request(&[b"EVAL", b"return redis.REDIS_VERSION_NUM", b"0"]);
        connection.send(&number);
        connection.expect_reply(b":459268\r\n");
    });
}

#[test]
fn client_info_has_the_address() {
    on_connection(|connection| {
        let client = read_text(connection, &[b"CLIENT", b"INFO"]);
        assert!(find_address(&client).ip().is_loopback(), "{client}");
    });
}

#[test]
fn client_list_has_the_address_of_every_client() {
    on_connections(2, |connections| {
        let mut addresses = Vec::new();
        for connection in connections.iter_mut() {
            let client = read_text(connection, &[b"CLIENT", b"INFO"]);
            addresses.push(find_address(&client));
        }
        assert_ne!(addresses[0], addresses[1]);
        run(&mut connections[0], "PING", b"+PONG\r\n");
        let clients = read_text(&mut connections[0], &[b"CLIENT", b"LIST"]);
        let listed: Vec<_> = clients.lines().map(find_address).collect();
        for address in addresses {
            assert!(listed.contains(&address), "{clients}");
        }
    });
}
