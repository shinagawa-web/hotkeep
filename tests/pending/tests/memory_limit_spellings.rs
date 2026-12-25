use support::{Start, start_with_memory_limit};

const TAKEN: [&str; 14] = [
    "20000000b",
    "20000000B",
    "20000K",
    "20000kb",
    "20000KB",
    "20m",
    "20MB",
    "20Mb",
    "20mB",
    "1g",
    "1G",
    "1gb",
    "1Gb",
    "00020mb",
];

const REFUSED: [&str; 19] = [
    "abc",
    "20x",
    "20tb",
    "20mib",
    "20mbmb",
    "-1",
    "-20mb",
    "+20mb",
    "1.5gb",
    "20.0mb",
    "1e9",
    "0x100",
    "18446744073709551616",
    "99999999999999999999mb",
    " ",
    "20 mb",
    " 20mb",
    "20mb ",
    "20000000 ",
];

#[test]
fn every_unit_is_taken() {
    for limit in TAKEN {
        let start = start_with_memory_limit(limit);
        assert!(matches!(start, Start::Answers), "{limit:?}: {start:?}");
    }
}

#[test]
fn values_that_cannot_be_read_end_the_server() {
    for limit in REFUSED {
        let start = start_with_memory_limit(limit);
        assert!(
            matches!(start, Start::Ends(status) if status.code().is_some_and(|code| code != 0)),
            "{limit:?}: {start:?}"
        );
    }
}
