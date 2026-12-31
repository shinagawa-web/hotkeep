use support::{exchange, on_connection, request};

const NOT_A_NUMBER: &str = "-ERR value is not an integer or out of range\r\n";
const TOO_MANY: &str = "-ERR Number of keys can't be greater than number of args\r\n";
const NOT_FOUND: &str = "-ERR Function not found\r\n";
const NO_SCRIPT: &str = "-NOSCRIPT No matching script.\r\n";
const NOT_ALLOWED: &str = "-ERR This Valkey command is not allowed from script\r\n";
const WRONG_NUMBER: &str = "-ERR Wrong number of args calling command from script\r\n";
const HASH: &str = "e0e1f9fabfc9d4800c877a703b823ac0578ff8db";

fn check(words: &[&str], reply: &str) {
    println!("{words:?}");
    let words: Vec<_> = words.iter().map(|word| word.as_bytes()).collect();
    on_connection(|connection| exchange(connection, &request(&words), reply.as_bytes()));
}

fn check_call(call: &str, reply: &str) {
    let script = format!("return redis.pcall({call})");
    check(&["EVAL", &script, "0"], reply);
}

#[test]
fn missing_functions_come_before_a_bad_number_of_keys() {
    for name in ["FCALL", "FCALL_RO"] {
        for count in ["a", "-1", "5", "9223372036854775808", ""] {
            check(&[name, "missing", count], NOT_FOUND);
        }
    }
}

#[test]
fn words_that_are_no_hash_come_before_a_bad_number_of_keys() {
    let short = &HASH[1..];
    let long = format!("{HASH}0");
    for name in ["EVALSHA", "EVALSHA_RO"] {
        for count in ["a", "-1", "5", "9223372036854775808", ""] {
            check(&[name, short, count], NO_SCRIPT);
            check(&[name, &long, count], NO_SCRIPT);
        }
        check(&[name, HASH, "0"], NO_SCRIPT);
        check(&[name, HASH, "a"], NOT_A_NUMBER);
        check(&[name, HASH, "5"], TOO_MANY);
    }
}

#[test]
fn a_bad_number_of_keys_comes_before_other_errors() {
    let code = "#!lua name=lib\nredis.register_function('writes', function() return 1 end)";
    check(&["FUNCTION", "LOAD", code], "$3\r\nlib\r\n");
    let bad_number = "-ERR Bad number of keys provided\r\n";
    check(&["EVAL", "return(", "a"], NOT_A_NUMBER);
    check(&["EVAL", "return(", "5"], TOO_MANY);
    check(&["FCALL", "writes", "a"], bad_number);
    check(&["FCALL_RO", "missing", "a"], NOT_FOUND);
}

#[test]
fn a_wrong_number_of_words_comes_before_a_command_scripts_may_not_use() {
    for call in [
        "'SAVE', 'a'",
        "'AUTH'",
        "'SUBSCRIBE'",
        "'READONLY', 'a'",
        "'CLIENT'",
        "'CLIENT', 'ID', 'a'",
        "'CONFIG', 'GET'",
    ] {
        check_call(call, WRONG_NUMBER);
    }
    for call in ["'SAVE'", "'CLIENT', 'ID'", "'CONFIG', 'GET', 'maxmemory'"] {
        check_call(call, NOT_ALLOWED);
    }
}

#[test]
fn a_wrong_number_of_words_after_a_subcommand_has_the_text_of_scripts() {
    for call in [
        "'XINFO', 'GROUPS'",
        "'XGROUP', 'DESTROY', 'x', 'a', 'b'",
        "'OBJECT', 'ENCODING'",
        "'MEMORY', 'USAGE'",
        "'PUBSUB', 'NUMPAT', 'a'",
        "'CLUSTER', 'KEYSLOT'",
    ] {
        check_call(call, WRONG_NUMBER);
    }
    let odd = "-ERR wrong number of arguments for 'hset' command\r\n";
    check_call("'HSET', 'h', 'a', 'b', 'c'", odd);
}
