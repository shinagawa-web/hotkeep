use support::{Connection, OK, array, on_connection, request, run};

const LARGEST: &str = "9223372036854775807";
const POLICIES: &[&str] = &[
    "volatile-lru",
    "volatile-lfu",
    "volatile-random",
    "volatile-ttl",
    "allkeys-lru",
    "allkeys-lfu",
    "allkeys-random",
    "noeviction",
];

struct Setting {
    name: &'static str,
    kind: &'static str,
    flags: &'static [&'static str],
    alias: &'static str,
    values: &'static [&'static str],
}

const fn setting(
    name: &'static str,
    kind: &'static str,
    flags: &'static [&'static str],
    alias: &'static str,
    values: &'static [&'static str],
) -> Setting {
    Setting {
        name,
        kind,
        flags,
        alias,
        values,
    }
}

const SETTINGS: &[Setting] = &[
    setting("appendonly", "bool", &["deny-loading"], "", &[]),
    setting(
        "busy-reply-threshold",
        "numeric",
        &[],
        "lua-time-limit",
        &["0", LARGEST],
    ),
    setting(
        "cluster-databases",
        "numeric",
        &["immutable"],
        "",
        &["1", "2147483647"],
    ),
    setting(
        "commandlog-execution-slower-than",
        "numeric",
        &[],
        "slowlog-log-slower-than",
        &["-1", LARGEST],
    ),
    setting(
        "commandlog-large-reply-max-len",
        "numeric",
        &[],
        "",
        &["0", LARGEST],
    ),
    setting(
        "commandlog-large-request-max-len",
        "numeric",
        &[],
        "",
        &["0", LARGEST],
    ),
    setting(
        "commandlog-reply-larger-than",
        "numeric",
        &[],
        "",
        &["-1", LARGEST],
    ),
    setting(
        "commandlog-request-larger-than",
        "numeric",
        &[],
        "",
        &["-1", LARGEST],
    ),
    setting(
        "commandlog-slow-execution-max-len",
        "numeric",
        &[],
        "slowlog-max-len",
        &["0", LARGEST],
    ),
    setting(
        "databases",
        "numeric",
        &["immutable"],
        "",
        &["1", "2147483647"],
    ),
    setting("dir", "special", &["protected", "deny-loading"], "", &[]),
    setting(
        "hotkeys-sampling-percentage",
        "numeric",
        &[],
        "",
        &["1", "100"],
    ),
    setting("hotkeys-top-k", "numeric", &[], "", &["0", "1000"]),
    setting("import-mode", "bool", &["debug"], "", &[]),
    setting(
        "latency-monitor-threshold",
        "numeric",
        &[],
        "",
        &["0", LARGEST],
    ),
    setting(
        "lua-time-limit",
        "numeric",
        &["alias"],
        "busy-reply-threshold",
        &["0", LARGEST],
    ),
    setting(
        "masterauth",
        "string",
        &["sensitive", "alias"],
        "primaryauth",
        &[],
    ),
    setting(
        "masteruser",
        "string",
        &["sensitive", "alias"],
        "primaryuser",
        &[],
    ),
    setting("maxclients", "numeric", &[], "", &["1", "4294967295"]),
    setting(
        "maxclients-reserved",
        "numeric",
        &[],
        "",
        &["0", "4294967295"],
    ),
    setting(
        "maxmemory",
        "numeric",
        &[],
        "",
        &["0", "18446744073709551615"],
    ),
    setting("maxmemory-policy", "enum", &[], "", POLICIES),
    setting("notify-keyspace-events", "special", &[], "", &[]),
    setting("primaryauth", "string", &["sensitive"], "masterauth", &[]),
    setting("primaryuser", "string", &["sensitive"], "masteruser", &[]),
    setting("priority-subnets", "string", &[], "", &[]),
    setting("requirepass", "string", &["sensitive"], "", &[]),
    setting("save", "special", &["multi-arg"], "", &[]),
    setting(
        "slowlog-log-slower-than",
        "numeric",
        &["alias"],
        "commandlog-execution-slower-than",
        &["-1", LARGEST],
    ),
    setting(
        "slowlog-max-len",
        "numeric",
        &["alias"],
        "commandlog-slow-execution-max-len",
        &["0", LARGEST],
    ),
];

fn text(value: &str) -> Vec<u8> {
    format!("${}\r\n{value}\r\n", value.len()).into()
}

fn described(setting: &Setting, protocol: u8) -> Vec<u8> {
    let mut fields = vec![
        (text("name"), text(setting.name)),
        (text("type"), text(setting.kind)),
        (text("flags"), array(setting.flags)),
    ];
    if !setting.alias.is_empty() {
        fields.push((text("alias"), text(setting.alias)));
    }
    if !setting.values.is_empty() {
        let name = ["range", "values"][usize::from(setting.kind == "enum")];
        fields.push((text(name), array(setting.values)));
    }
    let start = match protocol {
        3 => format!("%{}\r\n", fields.len()),
        _ => format!("*{}\r\n", fields.len() * 2),
    };
    let fields = fields
        .into_iter()
        .map(|(name, value)| [name, value].concat());
    [start.into_bytes(), fields.collect::<Vec<_>>().concat()].concat()
}

fn find(name: &str) -> &'static Setting {
    let mut settings = SETTINGS.iter();
    settings.find(|setting| setting.name == name).unwrap()
}

fn expect_settings(connection: &mut Connection, patterns: &[&str], names: &[&str]) {
    println!("{patterns:?}");
    let words = [&["CONFIG", "INFO"], patterns].concat();
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    let found = names.iter().map(|name| described(find(name), 2));
    let found: Vec<_> = found.collect();
    let start = format!("*{}\r\n", names.len()).into_bytes();
    connection.send(&request(&words));
    connection.expect_reply(&[start, found.concat()].concat());
}

#[test]
fn every_setting_is_described() {
    on_connection(|connection| {
        for setting in SETTINGS {
            expect_settings(connection, &[setting.name], &[setting.name]);
        }
    });
}

#[test]
fn maps_in_the_third_protocol() {
    on_connection(|connection| {
        connection.send(&request(&[b"HELLO", b"3"]));
        let mut received = Vec::new();
        while !received.ends_with(b"modules\r\n*0\r\n") {
            received.extend(connection.receive_exactly(1));
        }
        for name in ["maxmemory-policy", "lua-time-limit", "dir"] {
            let reply = [b"*1\r\n", &*described(find(name), 3)].concat();
            run(connection, &format!("CONFIG INFO {name}"), &reply);
        }
    });
}

#[test]
fn several_names_and_patterns() {
    on_connection(|connection| {
        expect_settings(connection, &["none"], &[]);
        expect_settings(connection, &["none*"], &[]);
        expect_settings(connection, &["MaxMemory"], &["maxmemory"]);
        expect_settings(
            connection,
            &["save", "maxmemory", "none", "SAVE"],
            &["maxmemory", "save"],
        );
        expect_settings(
            connection,
            &["maxclients*", "maxclients", "MAXCLIENTS-?eserved"],
            &["maxclients", "maxclients-reserved"],
        );
        expect_settings(
            connection,
            &["commandlog-*larger*", "*user"],
            &[
                "commandlog-reply-larger-than",
                "commandlog-request-larger-than",
                "masteruser",
                "primaryuser",
            ],
        );
    });
}

#[test]
fn errors() {
    on_connection(|connection| {
        let error = b"-ERR wrong number of arguments for 'config|info' command\r\n";
        run(connection, "CONFIG INFO", error);
        let error = b"-ERR This Valkey command is not allowed from script script: ";
        let script = "EVAL return(redis.call('CONFIG','INFO','save')) 0";
        let words: Vec<_> = script.split(' ').map(str::as_bytes).collect();
        connection.send(&request(&words));
        assert_eq!(connection.receive_exactly(error.len()), error);
        while connection.receive_exactly(1) != b"\n" {}
    });
}

#[test]
fn both_names_change_one_setting() {
    on_connection(|connection| {
        for (name, alias, value) in [
            (
                "commandlog-execution-slower-than",
                "slowlog-log-slower-than",
                "20000",
            ),
            ("commandlog-slow-execution-max-len", "slowlog-max-len", "64"),
        ] {
            let line = format!("CONFIG GET {alias}");
            let before = if value == "64" { "128" } else { "10000" };
            run(connection, &line, &array(&[alias, before]));
            for (written, read) in [(name, alias), (alias, name)] {
                run(connection, &format!("CONFIG SET {written} {value}"), OK);
                let shown = array(&[read, value]);
                run(connection, &format!("CONFIG GET {read}"), &shown);
                run(connection, &format!("CONFIG SET {read} {before}"), OK);
                let shown = array(&[written, before]);
                run(connection, &format!("CONFIG GET {written}"), &shown);
            }
            let error = format!(
                "-ERR CONFIG SET failed (possibly related to argument '{alias}') - \
                 duplicate parameter\r\n"
            );
            let line = format!("CONFIG SET {name} 1 {alias} 1");
            run(connection, &line, error.as_bytes());
        }
    });
}
