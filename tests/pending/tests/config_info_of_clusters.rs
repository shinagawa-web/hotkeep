use support::{array, on_connection, run};

const ENDPOINTS: &[&str] = &["ip", "hostname", "unknown-endpoint"];

fn text(value: &str) -> Vec<u8> {
    format!("${}\r\n{value}\r\n", value.len()).into()
}

fn described(name: &str, kind: &str, values: &[&str]) -> Vec<u8> {
    let mut words = ["name", name, "type", kind, "flags"].map(text).to_vec();
    words.push(b"*0\r\n".to_vec());
    if !values.is_empty() {
        words.extend([text("values"), array(values)]);
    }
    let start = format!("*1\r\n*{}\r\n", words.len());
    [start.into_bytes(), words.concat()].concat()
}

#[test]
fn settings_of_host_names() {
    on_connection(|connection| {
        for (name, kind, values) in [
            ("cluster-announce-hostname", "string", &[][..]),
            ("cluster-preferred-endpoint-type", "enum", ENDPOINTS),
        ] {
            let line = format!("CONFIG INFO {name}");
            run(connection, &line, &described(name, kind, values));
        }
    });
}
