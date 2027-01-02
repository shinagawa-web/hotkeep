use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{Connection, OK, bulk, exchange, request, run, start_server_with};

const LIMIT: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_millis(20);
const SIZE: usize = 1_000_000;
const COUNTS: [&str; 3] = [
    "number_of_cached_scripts",
    "number_of_libraries",
    "number_of_functions",
];
const IN_LUA: [&str; 4] = [
    "used_memory_lua",
    "used_memory_vm_eval",
    "used_memory_vm_functions",
    "used_memory_vm_total",
];

fn read_memory(connection: &mut Connection) -> String {
    connection.send(&request(&[b"INFO", b"memory"]));
    let mut length = Vec::new();
    while !length.ends_with(b"\r\n") {
        length.extend(connection.receive_exactly(1));
    }
    let length = str::from_utf8(&length[1..]).unwrap().trim_end();
    let text = connection.receive_exactly(length.parse::<usize>().unwrap() + 2);
    String::from_utf8(text).unwrap()
}

fn field(text: &str, name: &str) -> String {
    let mut fields = text.lines().filter_map(|line| line.split_once(':'));
    let found = fields.find(|(field, _)| *field == name);
    let found = found.unwrap_or_else(|| panic!("INFO has no {name}"));
    found.1.into()
}

fn number(connection: &mut Connection, name: &str) -> usize {
    field(&read_memory(connection), name).parse().unwrap()
}

fn expect_counts(connection: &mut Connection, wanted: [usize; 3]) {
    let found = COUNTS.map(|name| number(connection, name));
    assert_eq!(found, wanted, "{COUNTS:?}");
}

fn load_library(connection: &mut Connection, name: &str, text: &str) {
    let code = format!(
        "#!lua name={name}\nlocal text = '{text}' \
         redis.register_function('{name}_1', function() return #text end) \
         redis.register_function('{name}_2', function() return 2 end)"
    );
    let load = request(&[b"FUNCTION", b"LOAD", code.as_bytes()]);
    exchange(connection, &load, &bulk(name.as_bytes()));
}

fn expect_less(connection: &mut Connection, name: &str, most: usize) {
    let start = Instant::now();
    while number(connection, name) > most {
        assert!(start.elapsed() < LIMIT, "{name} is over {most}");
        sleep(PAUSE);
    }
}

#[test]
fn scripts_and_functions_are_counted() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("counts");
    expect_counts(connection, [0, 0, 0]);
    run(connection, "EVAL return(1) 0", b":1\r\n");
    run(connection, "EVAL return(1) 0", b":1\r\n");
    expect_counts(connection, [1, 0, 0]);
    let hash = bulk(b"7f923f79fe76194c868d7e1d0820de36700eb649");
    exchange(
        connection,
        &request(&[b"SCRIPT", b"LOAD", b"return 2"]),
        &hash,
    );
    load_library(connection, "one", "a");
    load_library(connection, "two", "b");
    expect_counts(connection, [2, 2, 4]);
    run(connection, "FUNCTION DELETE one", OK);
    expect_counts(connection, [2, 1, 2]);
    run(connection, "SCRIPT FLUSH ASYNC", OK);
    expect_counts(connection, [0, 1, 2]);
    run(connection, "FUNCTION FLUSH ASYNC", OK);
    expect_counts(connection, [0, 0, 0]);
}

#[test]
fn flushes_give_the_memory_of_scripts_back() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("scripts");
    let text = "x".repeat(SIZE);
    run(connection, "EVAL return(1) 0", b":1\r\n");
    for mode in ["ASYNC", "SYNC"] {
        let script = format!("local text = '{text}' return #text");
        let eval = request(&[b"EVAL", script.as_bytes(), b"0"]);
        let before = number(connection, "used_memory_vm_eval");
        exchange(connection, &eval, format!(":{SIZE}\r\n").as_bytes());
        assert!(number(connection, "used_memory_vm_eval") > before + SIZE / 2);
        assert!(number(connection, "used_memory_scripts_eval") > SIZE);
        run(connection, &format!("SCRIPT FLUSH {mode}"), OK);
        expect_less(connection, "used_memory_vm_eval", before + SIZE / 2);
        expect_less(connection, "used_memory_scripts_eval", SIZE / 2);
    }
}

#[test]
fn flushes_give_the_memory_of_functions_back() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("functions");
    let text = "x".repeat(SIZE);
    load_library(connection, "small", "a");
    for mode in ["ASYNC", "SYNC"] {
        let before = number(connection, "used_memory_vm_functions");
        load_library(connection, "large", &text);
        let reply = format!(":{SIZE}\r\n");
        run(connection, "FCALL large_1 0", reply.as_bytes());
        let used = number(connection, "used_memory_vm_functions");
        assert!(
            used > before + SIZE / 2,
            "{used} bytes after {before}, {mode}"
        );
        assert!(number(connection, "used_memory_functions") > SIZE);
        run(connection, &format!("FUNCTION FLUSH {mode}"), OK);
        expect_less(connection, "used_memory_vm_functions", before + SIZE / 2);
        expect_less(connection, "used_memory_functions", SIZE / 2);
    }
}

#[test]
fn sums_and_short_forms_fit_the_numbers() {
    let server = start_server_with(&[], &[]);
    let connection = &mut server.connect("sums");
    run(connection, "EVAL return(1) 0", b":1\r\n");
    load_library(connection, "one", "a");
    let text = read_memory(connection);
    let read = |name: &str| field(&text, name).parse::<usize>().unwrap();
    for name in IN_LUA {
        assert!(read(name) > 0, "{name}");
    }
    assert_eq!(read("used_memory_lua"), read("used_memory_vm_eval"));
    let parts = read("used_memory_scripts_eval") + read("used_memory_functions");
    assert_eq!(read("used_memory_scripts"), parts);
    for name in [
        "used_memory_lua",
        "used_memory_vm_total",
        "used_memory_scripts",
    ] {
        let (bytes, shown) = (read(name), field(&text, &format!("{name}_human")));
        let wanted = match bytes {
            0..1024 => format!("{bytes}B"),
            _ => format!("{:.2}K", bytes as f64 / 1024.0),
        };
        assert_eq!(shown, wanted, "{name}");
    }
}
