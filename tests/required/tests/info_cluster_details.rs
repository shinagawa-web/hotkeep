use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, request, run, start_cluster, start_server};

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

const HEADER: &str = "# Cluster Info";
const NAMES: [&str; 18] = [
    "cluster_state",
    "cluster_slots_assigned",
    "cluster_slots_ok",
    "cluster_slots_pfail",
    "cluster_slots_fail",
    "cluster_nodes_pfail",
    "cluster_nodes_fail",
    "cluster_voting_nodes_pfail",
    "cluster_voting_nodes_fail",
    "cluster_known_nodes",
    "cluster_size",
    "cluster_current_epoch",
    "cluster_my_epoch",
    "cluster_stats_messages_sent",
    "cluster_stats_messages_received",
    "total_cluster_links_buffer_limit_exceeded",
    "total_cluster_links_established_inbound",
    "total_cluster_links_established_outbound",
];
const LINKS: [&str; 2] = [
    "total_cluster_links_established_inbound",
    "total_cluster_links_established_outbound",
];

fn links(text: &str) -> [u64; 2] {
    LINKS.map(|name| find(text, name).parse().unwrap())
}

#[test]
fn the_details_of_a_cluster_are_in_a_section_of_their_own() {
    let servers = start_cluster(3);
    let connection = &mut servers[0].connect("");
    for line in [
        "INFO everything",
        "INFO all",
        "INFO cluster_info",
        "INFO CLUSTER_INFO",
        "INFO cluster_info cluster",
    ] {
        let text = ask(connection, line);
        let details = text.split(HEADER).nth(1).expect(&text);
        let details = details.split("\r\n\r\n").next().unwrap();
        assert!(details.starts_with("\r\ncluster_state:ok\r\n"), "{text}");
        expect_order(details, &NAMES);
        for (name, value) in [
            ("cluster_slots_assigned", "16384"),
            ("cluster_slots_ok", "16384"),
            ("cluster_slots_fail", "0"),
            ("cluster_known_nodes", "3"),
            ("cluster_size", "3"),
            ("cluster_my_epoch", "1"),
        ] {
            assert_eq!(find(details, name), value, "{line}");
        }
    }
    let text = ask(connection, "INFO everything");
    let places = ["# Cluster\r\n", HEADER, "# Keyspace"].map(|title| text.find(title).unwrap());
    assert!(places.is_sorted(), "{text}");
    for line in ["INFO", "INFO default", "INFO cluster"] {
        let text = ask(connection, line);
        assert_eq!(find(&text, "cluster_enabled"), "1");
        assert!(!text.contains(HEADER) && !text.contains("cluster_state"));
    }
}

#[test]
fn the_details_are_empty_without_a_cluster() {
    let server = start_server();
    let connection = &mut server.connect("");
    assert_eq!(ask(connection, "INFO cluster_info"), "# Cluster Info\r\n");
    let text = ask(connection, "INFO everything");
    assert!(text.contains("\r\n\r\n# Cluster Info\r\n\r\n"), "{text}");
    assert!(!ask(connection, "INFO").contains(HEADER));
}

#[test]
fn links_between_servers_are_counted() {
    let servers = start_cluster(3);
    let connection = &mut servers[0].connect("");
    for line in ["CLUSTER INFO", "INFO cluster_info"] {
        wait_for(connection, line, |text| {
            links(text).iter().all(|count| *count >= 2)
        });
    }
    run(connection, "CONFIG RESETSTAT", OK);
    let [inbound, outbound] = links(&ask(connection, "CLUSTER INFO"));
    assert!(inbound < 2 && outbound < 2, "{inbound} {outbound}");
}
