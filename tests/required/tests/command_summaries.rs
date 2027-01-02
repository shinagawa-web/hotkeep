use support::{Connection, on_connection, request};

type Fields = Vec<(String, String)>;

fn read_line(connection: &mut Connection) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    String::from_utf8(line).unwrap().trim_end().into()
}

fn read_text(connection: &mut Connection) -> String {
    let length = read_line(connection);
    let length: usize = length.strip_prefix('$').unwrap().parse().unwrap();
    let text = connection.receive_exactly(length + 2);
    String::from_utf8(text).unwrap().trim_end().into()
}

fn skip(connection: &mut Connection) {
    let line = read_line(connection);
    let count = || line[1..].parse::<usize>().unwrap();
    match &line[..1] {
        "$" => {
            connection.receive_exactly(count() + 2);
        }
        "*" => (0..count()).for_each(|_| skip(connection)),
        _ => {}
    }
}

fn list(connection: &mut Connection, arguments: &[&[u8]]) -> Vec<String> {
    connection.send(&request(arguments));
    let count = read_line(connection)[1..].parse().unwrap();
    (0..count).map(|_| read_text(connection)).collect()
}

/// The first three fields, which are all texts.
fn read_docs(connection: &mut Connection, name: &str) -> Fields {
    connection.send(&request(&[b"COMMAND", b"DOCS", name.as_bytes()]));
    assert_eq!(read_line(connection), "*2", "{name}");
    assert_eq!(read_text(connection), name);
    let count: usize = read_line(connection)[1..].parse().unwrap();
    let fields = (0..3).map(|_| (read_text(connection), read_text(connection)));
    let fields = fields.collect();
    (6..count).for_each(|_| skip(connection));
    fields
}

fn is_version(text: &str) -> bool {
    let parts: Vec<_> = text.split('.').map(str::parse::<u8>).collect();
    parts.len() == 3 && parts.iter().all(Result::is_ok)
}

#[test]
fn every_command_has_a_summary_and_a_version() {
    on_connection(|connection| {
        let names = list(connection, &[b"COMMAND", b"LIST"]);
        assert!(names.len() > 200);
        for name in names {
            let fields = read_docs(connection, &name);
            let shown: Vec<_> = fields.iter().map(|(field, _)| field).collect();
            assert_eq!(shown, ["summary", "since", "group"], "{name}");
            assert!(!fields[0].1.is_empty(), "{name}: {fields:?}");
            assert!(is_version(&fields[1].1), "{name}: {fields:?}");
        }
    });
}

#[test]
fn versions_in_which_commands_came() {
    on_connection(|connection| {
        for (name, since) in [
            ("get", "1.0.0"),
            ("hset", "2.0.0"),
            ("config|get", "2.0.0"),
            ("acl|whoami", "6.0.0"),
            ("object|help", "6.2.0"),
            ("function|load", "7.0.0"),
            ("hexpire", "9.0.0"),
            ("phset", "9.2.0"),
        ] {
            assert_eq!(read_docs(connection, name)[1].1, since, "{name}");
        }
    });
}

#[test]
fn summaries_of_path_hashes_name_the_type() {
    on_connection(|connection| {
        let wanted: [&[u8]; 5] = [b"COMMAND", b"LIST", b"FILTERBY", b"ACLCAT", b"pathhash"];
        let names = list(connection, &wanted);
        assert_eq!(names.len(), 12);
        for name in names {
            let summary = &read_docs(connection, &name)[0].1;
            assert!(summary.to_lowercase().contains("path hash"), "{summary}");
        }
    });
}
