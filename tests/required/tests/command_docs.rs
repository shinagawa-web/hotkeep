use support::{Connection, OK, check, on_connection, request, run};

#[derive(Clone, Debug, PartialEq)]
enum Reply {
    Text(String),
    Number(i64),
    List(Vec<Reply>),
}

use Reply::{List, Number, Text};

impl Reply {
    fn text(&self) -> &str {
        match self {
            Text(text) => text,
            other => panic!("no text: {other:?}"),
        }
    }

    fn list(&self) -> &[Reply] {
        match self {
            List(values) => values,
            other => panic!("no list: {other:?}"),
        }
    }

    fn names(&self) -> Vec<&str> {
        self.list().iter().step_by(2).map(Reply::text).collect()
    }

    fn find(&self, name: &str) -> Option<&Reply> {
        let pairs = self.list().chunks(2);
        let mut found = pairs.filter(|pair| pair[0].text() == name);
        found.next().map(|pair| &pair[1])
    }

    fn get(&self, name: &str) -> &Reply {
        self.find(name)
            .unwrap_or_else(|| panic!("no {name} in {self:?}"))
    }
}

fn read_reply(connection: &mut Connection, kinds: &mut String) -> Reply {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        line.extend(connection.receive_exactly(1));
    }
    let line = String::from_utf8(line).unwrap();
    let (kind, rest) = line.trim_end().split_at(1);
    kinds.push_str(kind);
    let count = || rest.parse::<usize>().expect(&line);
    let count = match kind {
        "+" => return Text(rest.to_string()),
        ":" => return Number(rest.parse().unwrap()),
        "$" => {
            let text = connection.receive_exactly(count() + 2);
            return Text(String::from_utf8(text).unwrap().trim_end().to_string());
        }
        "*" | "~" => count(),
        "%" => count() * 2,
        _ => panic!("{line}"),
    };
    List((0..count).map(|_| read_reply(connection, kinds)).collect())
}

fn ask_with_kinds(connection: &mut Connection, line: &str) -> (Reply, String) {
    let words: Vec<_> = line.split(' ').map(str::as_bytes).collect();
    connection.send(&request(&words));
    let mut kinds = String::new();
    (read_reply(connection, &mut kinds), kinds)
}

fn ask(connection: &mut Connection, line: &str) -> Reply {
    ask_with_kinds(connection, line).0
}

fn describe(argument: &Reply) -> String {
    let (mut start, mut end) = (String::new(), String::new());
    if let Some(flags) = argument.find("flags") {
        let flags: Vec<_> = flags.list().iter().map(Reply::text).collect();
        start = format!("{}:", flags.join("+"));
    }
    if let Some(token) = argument.find("token") {
        start += &format!("{}=", token.text());
    }
    if let Some(Number(place)) = argument.find("key_spec_index") {
        end = format!("@{place}");
    }
    let kind = argument.get("type").text();
    if let Some(parts) = argument.find("arguments") {
        assert_eq!(argument.find("display_text"), None, "{argument:?}");
        end = format!("({})", describe_all(parts));
    } else {
        assert!(argument.find("display_text").is_some(), "{argument:?}");
    }
    assert!(!argument.get("name").text().is_empty(), "{argument:?}");
    start + kind + &end
}

fn describe_all(arguments: &Reply) -> String {
    let parts: Vec<_> = arguments.list().iter().map(describe).collect();
    parts.join(" ")
}

fn check_arguments(known: &[(&str, &str)]) {
    on_connection(|connection| {
        for (name, arguments) in known {
            let reply = ask(connection, &format!("COMMAND DOCS {name}"));
            let found = describe_all(reply.get(name).get("arguments"));
            assert_eq!(found, *arguments, "{name}");
        }
    });
}

#[test]
fn groups() {
    on_connection(|connection| {
        for (group, names) in [
            ("bitmap", "setbit bitop"),
            (
                "cluster",
                "asking cluster cluster|slots clusterscan readonly",
            ),
            ("connection", "client client|list echo hello select"),
            (
                "generic",
                "copy expire object object|freq sort sort_ro wait",
            ),
            ("geo", "geoadd georadius"),
            ("hash", "hget hexpire"),
            ("hyperloglog", "pfadd pfcount"),
            ("list", "blpop lmove"),
            ("pathhash", "phget phset"),
            ("pubsub", "publish pubsub pubsub|numpat spublish"),
            ("scripting", "eval fcall_ro function function|load script"),
            (
                "server",
                "acl|whoami command command|docs config config|get",
            ),
            ("server", "dbsize flushall lastsave swapdb time"),
            ("set", "sadd sinterstore"),
            ("sorted-set", "bzpopmin zadd"),
            ("stream", "xadd xgroup xgroup|create xinfo xread"),
            ("string", "get lcs msetex set"),
            ("transactions", "exec multi watch"),
        ] {
            let reply = ask(connection, &format!("COMMAND DOCS {names}"));
            assert_eq!(reply.names(), names.split(' ').collect::<Vec<_>>());
            for name in names.split(' ') {
                assert_eq!(reply.get(name).get("group").text(), group, "{name}");
            }
        }
    });
}

#[test]
fn kinds_of_arguments() {
    check_arguments(&[
        ("get", "key@0"),
        ("append", "key@0 string"),
        ("decrby", "key@0 integer"),
        ("del", "multiple:key@0"),
        ("incrbyfloat", "key@0 double"),
        ("keys", "pattern"),
        ("rename", "key@0 key@1"),
        ("config|get", "multiple:string"),
        ("object|encoding", "key@0"),
        ("xgroup|destroy", "key@0 string"),
        ("blpop", "multiple:key@0 double"),
        (
            "eval",
            "string integer optional+multiple:key@0 optional+multiple:string",
        ),
    ]);
}

#[test]
fn choices_and_blocks() {
    let order = "optional:oneof(NX=pure-token block(optional:XX=pure-token \
        optional:oneof(GT=pure-token LT=pure-token)))";
    let fields = "FIELDS=block(integer multiple:string)";
    check_arguments(&[
        ("expireat", &format!("key@0 unix-time {order}")),
        ("hexpire", &format!("key@0 integer {order} {fields}")),
        ("httl", &format!("key@0 {fields}")),
        ("hset", "key@0 multiple:block(string string)"),
        (
            "zadd",
            &format!(
                "key@0 {order} optional:CH=pure-token optional:INCR=pure-token \
                    multiple:block(double string)"
            ),
        ),
        (
            "lcs",
            "key@0 key@0 optional:oneof(LEN=pure-token IDX=pure-token) \
                optional:MINMATCHLEN=integer optional:WITHMATCHLEN=pure-token",
        ),
        (
            "restore",
            "key@0 integer string optional:REPLACE=pure-token optional:ABSTTL=pure-token \
                optional:oneof(IDLETIME=integer FREQ=integer)",
        ),
        (
            "sort",
            "key@0 optional:BY=pattern@1 optional:LIMIT=block(integer integer) \
                optional+multiple+multiple_token:GET=pattern@1 \
                optional:oneof(ASC=pure-token DESC=pure-token) optional:ALPHA=pure-token \
                optional:STORE=key@2",
        ),
        (
            "xadd",
            "key@0 optional:NOMKSTREAM=pure-token \
                optional:block(oneof(MAXLEN=pure-token MINID=pure-token) \
                optional:oneof(==pure-token ~=pure-token) string optional:LIMIT=integer) \
                oneof(*=pure-token string) multiple:block(string string)",
        ),
        (
            "zunionstore",
            "key@0 integer multiple:key@1 optional+multiple:WEIGHTS=double \
                optional:AGGREGATE=oneof(SUM=pure-token MIN=pure-token MAX=pure-token)",
        ),
    ]);
}

#[test]
fn names_of_arguments() {
    on_connection(|connection| {
        let reply = ask(connection, "COMMAND DOCS hexpireat");
        let arguments = reply.get("hexpireat").get("arguments").list();
        assert_eq!(arguments[0].get("name").text(), "key");
        let names = ["name", "display_text"].map(|name| arguments[1].get(name).text());
        assert_eq!(names, ["unix-time-seconds"; 2]);
        let parts = arguments[3].get("arguments").list();
        assert_eq!(parts[0].get("name").text(), "numfields");
        let first = &arguments[2].get("arguments").list()[0];
        assert_eq!(first.get("name").text(), "nx");
    });
}

#[test]
fn subcommands() {
    on_connection(|connection| {
        let reply = ask(connection, "COMMAND DOCS config");
        let found = reply.get("config").get("subcommands");
        for name in [
            "config|get",
            "config|help",
            "config|resetstat",
            "config|set",
        ] {
            let alone = ask(connection, &format!("COMMAND DOCS {name}"));
            assert_eq!(alone.names(), [name]);
            assert_eq!(found.get(name), alone.get(name));
        }
        let reply = ask(connection, "COMMAND DOCS get config|get time");
        for name in ["get", "config|get", "time"] {
            assert_eq!(reply.get(name).find("subcommands"), None);
        }
        assert_eq!(reply.get("time").find("arguments"), None);
    });
}

#[test]
fn names_that_are_known_or_not() {
    on_connection(|connection| {
        for (asked, answered) in [
            ("GeT CONFIG|Get", &["get", "config|get"][..]),
            ("nope set config|nope get", &["set", "get"]),
            ("get get", &["get", "get"]),
            ("config get", &["config", "get"]),
            ("get|nope get* |", &[]),
        ] {
            let reply = ask(connection, &format!("COMMAND DOCS {asked}"));
            assert_eq!(reply.names(), answered, "{asked}");
        }
        run(connection, "COMMAND DOCS nope", b"*0\r\n");
        connection.send(&request(&[b"COMMAND", b"DOCS", b"\xff\x00", b""]));
        connection.expect_reply(b"*0\r\n");
    });
}

#[test]
fn all_commands() {
    on_connection(|connection| {
        let all = ask(connection, "COMMAND DOCS");
        let names = all.names();
        assert_eq!(ask(connection, "COMMAND COUNT"), Number(names.len() as i64));
        assert!(names.iter().all(|name| !name.contains('|')), "{names:?}");
        for name in names {
            let reply = ask(connection, &format!("COMMAND DOCS {name}"));
            assert_eq!(
                reply.list(),
                [Text(name.to_string()), all.get(name).clone()]
            );
        }
    });
}

#[test]
fn every_command_with_words_describes_them() {
    on_connection(|connection| {
        let all = ask(connection, "COMMAND DOCS");
        for name in all.names() {
            let information = ask(connection, &format!("COMMAND INFO {name}"));
            let length = &information.list()[0].list()[1];
            let (entry, is_short) = (all.get(name), matches!(length, Number(-1..=1)));
            let is_described = ["arguments", "subcommands"]
                .iter()
                .any(|field| entry.find(field).is_some());
            let has_no_words = ["debug", "pfselftest"].contains(&name);
            assert!(
                is_described || is_short || has_no_words,
                "{name}: {entry:?}"
            );
        }
    });
}

#[test]
fn maps_and_sets_of_protocol_3() {
    on_connection(|connection| {
        let name = "config|get";
        let (old, kinds) = ask_with_kinds(connection, &format!("COMMAND DOCS {name}"));
        assert!(!kinds.contains(['%', '~']), "{kinds}");
        connection.send(&request(&[b"HELLO", b"3"]));
        read_reply(connection, &mut String::new());
        let (new, kinds) = ask_with_kinds(connection, &format!("COMMAND DOCS {name}"));
        assert_eq!(old, new);
        assert!(kinds.starts_with("%$%"), "{kinds}");
        assert!(kinds.ends_with("$*%$$$$$$$~+"), "{kinds}");
        run(connection, "COMMAND DOCS nope", b"%0\r\n");
        let (reply, kinds) = ask_with_kinds(connection, "COMMAND DOCS config");
        assert!(reply.get("config").find("subcommands").is_some());
        assert!(kinds.contains("$%$%"), "{kinds}");
    });
}

#[test]
fn docs_inside_a_transaction() {
    check(&[
        ("MULTI", OK),
        ("COMMAND DOCS nope", b"+QUEUED\r\n"),
        ("EXEC", b"*1\r\n*0\r\n"),
    ]);
}

#[test]
fn entry_of_docs() {
    on_connection(|connection| {
        let entry = "*1\r\n*10\r\n$12\r\ncommand|docs\r\n:-2\r\n*2\r\n+loading\r\n+stale\r\n\
            :0\r\n:0\r\n:0\r\n*2\r\n+@slow\r\n+@connection\r\n\
            *1\r\n$29\r\nnondeterministic_output_order\r\n*0\r\n*0\r\n";
        run(connection, "COMMAND INFO command|docs", entry.as_bytes());
    });
}
