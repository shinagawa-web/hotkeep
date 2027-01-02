use support::{Connection, OK, bulk, request, run, start_server};

const NAMES: [&str; 35] = [
    "peak.allocated",
    "total.allocated",
    "startup.allocated",
    "replication.backlog",
    "replicas.repl.buffer",
    "clients.slaves",
    "clients.normal",
    "cluster.links",
    "cluster.slot_import",
    "cluster.slot_export",
    "aof.buffer",
    "lua.caches",
    "functions.caches",
    "db.0",
    "overhead.db.hashtable.lut",
    "overhead.db.hashtable.rehashing",
    "overhead.total",
    "db.dict.rehashing.count",
    "keys.count",
    "keys.bytes-per-key",
    "dataset.bytes",
    "dataset.percentage",
    "peak.percentage",
    "allocator.allocated",
    "allocator.active",
    "allocator.resident",
    "allocator.muzzy",
    "allocator-fragmentation.ratio",
    "allocator-fragmentation.bytes",
    "allocator-rss.ratio",
    "allocator-rss.bytes",
    "rss-overhead.ratio",
    "rss-overhead.bytes",
    "fragmentation",
    "fragmentation.bytes",
];
const BEFORE_DATABASES: usize = 13;

fn ask(connection: &mut Connection, line: &str) -> String {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    let end = b"the end of the reply";
    let echo = bulk(end);
    connection.send(&[request(&words), request(&[b"ECHO", end])].concat());
    let mut reply = Vec::new();
    while !reply.ends_with(&echo) {
        reply.extend(connection.receive_exactly(1));
    }
    reply.truncate(reply.len() - echo.len());
    String::from_utf8(reply).unwrap()
}

/// The fields of the figures in RESP3, without the two of each database.
fn read_figures(reply: &str) -> Vec<(String, String)> {
    let mut lines = reply.lines().skip(1);
    let mut figures = Vec::new();
    while let Some(length) = lines.next() {
        assert!(length.starts_with('$'), "{length}");
        let name = lines.next().unwrap();
        let value = lines.next().unwrap();
        if name.starts_with("db.") && !name.starts_with("db.dict") {
            assert_eq!(value, "%2");
            for part in ["overhead.hashtable.main", "overhead.hashtable.expires"] {
                lines.next().unwrap();
                assert_eq!(lines.next(), Some(part));
                assert!(lines.next().unwrap().starts_with(':'));
            }
        }
        figures.push((name.into(), value.into()));
    }
    figures
}

fn find(figures: &[(String, String)], name: &str) -> f64 {
    let (_, value) = figures.iter().find(|(known, _)| known == name).unwrap();
    value[1..].parse().unwrap()
}

#[test]
fn stats_shows_every_figure() {
    let server = start_server();
    let mut connection = server.connect("");
    ask(&mut connection, "HELLO 3");
    let empty = ask(&mut connection, "MEMORY STATS");
    assert!(empty.starts_with("%35\r\n"), "{empty}");
    let figures = read_figures(&empty);
    let names: Vec<_> = figures.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, NAMES);
    for (name, value) in &figures {
        let is_part = name.ends_with("ratio") || name.ends_with("percentage");
        let sign = match name.as_str() {
            "db.0" => '%',
            "fragmentation" => ',',
            _ => [':', ','][usize::from(is_part)],
        };
        assert!(value.starts_with(sign), "{name}: {value}");
    }
}

#[test]
fn stats_counts_the_keys_of_each_database() {
    let server = start_server();
    let mut connection = server.connect("");
    ask(&mut connection, "HELLO 3");
    run(&mut connection, "MSET a 1 b 2 c 3", OK);
    run(&mut connection, "SELECT 2", OK);
    run(&mut connection, "SET d 4 EX 1000", OK);
    let filled = ask(&mut connection, "MEMORY STATS");
    assert!(filled.starts_with("%36\r\n"), "{filled}");
    let figures = read_figures(&filled);
    assert_eq!(figures[BEFORE_DATABASES].0, "db.0");
    assert_eq!(figures[BEFORE_DATABASES + 1].0, "db.2");
    assert_eq!(find(&figures, "keys.count"), 4.0);
    let total = find(&figures, "total.allocated");
    assert!(total > 0.0);
    assert!(find(&figures, "peak.allocated") > 0.0);
    assert!(find(&figures, "allocator.resident") > 0.0);
    assert!(find(&figures, "dataset.bytes") <= total);
    let before = find(&figures, "dataset.bytes");
    let value = "x".repeat(1 << 20);
    run(&mut connection, &format!("SET large {value}"), OK);
    let figures = read_figures(&ask(&mut connection, "MEMORY STATS"));
    assert!(find(&figures, "dataset.bytes") > before + 1_000_000.0);
    assert_eq!(find(&figures, "keys.count"), 5.0);
}

#[test]
fn stats_is_a_flat_list_in_resp2() {
    let server = start_server();
    let mut connection = server.connect("");
    let reply = ask(&mut connection, "MEMORY STATS");
    assert!(
        reply.starts_with("*70\r\n$14\r\npeak.allocated\r\n:"),
        "{reply}"
    );
}

#[test]
fn doctor_finds_little_to_say_about_an_empty_server() {
    let server = start_server();
    let mut connection = server.connect("");
    let text = "Hi Sam, this instance is empty or is using very little memory, my issues detector \
        can't be used in these conditions. Please, leave for your mission on Earth and fill it \
        with some data. The new Sam and I will be back to our programming as soon as I finished \
        rebooting.\n";
    run(&mut connection, "MEMORY DOCTOR", &bulk(text.as_bytes()));
    ask(&mut connection, "HELLO 3");
    let long = format!("={}\r\ntxt:{text}\r\n", text.len() + 4);
    run(&mut connection, "MEMORY DOCTOR", long.as_bytes());
}

#[test]
fn doctor_tells_of_a_peak() {
    let server = start_server();
    let mut connection = server.connect("");
    let value = "x".repeat(10 << 20);
    for key in ["a", "b", "c", "d"] {
        run(&mut connection, &format!("SET {key} {value}"), OK);
    }
    ask(&mut connection, "INFO memory");
    run(&mut connection, "DEL b c d", b":3\r\n");
    let report = ask(&mut connection, "MEMORY DOCTOR");
    assert!(report.contains("Sam, I detected a few issues"), "{report}");
    assert!(report.contains(" * Peak memory: "), "{report}");
}

#[test]
fn purge_and_malloc_stats_answer() {
    let server = start_server();
    let mut connection = server.connect("");
    run(&mut connection, "MEMORY PURGE", OK);
    let stats = ask(&mut connection, "MEMORY MALLOC-STATS");
    assert!(stats.starts_with('$'), "{stats}");
    assert!(stats.contains("jemalloc statistics"), "{stats}");
    ask(&mut connection, "HELLO 3");
    let stats = ask(&mut connection, "MEMORY MALLOC-STATS");
    assert!(stats.starts_with('='), "{stats}");
}

#[test]
fn reports_take_no_more_words() {
    let server = start_server();
    let mut connection = server.connect("");
    for name in ["doctor", "stats", "purge", "malloc-stats"] {
        let error = format!("-ERR wrong number of arguments for 'memory|{name}' command\r\n");
        run(
            &mut connection,
            &format!("MEMORY {name} x"),
            error.as_bytes(),
        );
        let known = ask(&mut connection, &format!("COMMAND INFO memory|{name}"));
        let shown = format!("memory|{name}");
        assert!(known.contains(&format!("\r\n{shown}\r\n:2\r\n")), "{known}");
        let rule = format!("ACL SETUSER alice +{shown}");
        run(&mut connection, &rule, OK);
    }
}
