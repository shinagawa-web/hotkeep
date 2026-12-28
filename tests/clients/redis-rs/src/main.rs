use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;

use redis::{
    Client, Commands, Connection, ExistenceCheck, RedisResult, SetExpiry, SetOptions, Value,
};

type Texts = Vec<String>;
type Sorted = BTreeSet<String>;

fn out<T: Debug>(name: &str, reply: RedisResult<T>) {
    let text = match reply {
        Ok(value) => format!("{value:?}"),
        Err(error) => format!("ERR: {error}"),
    };
    println!("{name}\t{}", text.replace('\n', "~"));
}

fn connect(port: u16, password: &str, database: u8) -> RedisResult<Connection> {
    let login = if password.is_empty() {
        String::new()
    } else {
        format!(":{password}@")
    };
    Client::open(format!("redis://{login}127.0.0.1:{port}/{database}"))?.get_connection()
}

fn set(port: u16, password: &str, database: u8) -> RedisResult<Value> {
    connect(port, password, database)?.set("d1", "x")
}

fn watch_conflict(r: &mut Connection) -> RedisResult<Value> {
    redis::cmd("WATCH").arg("m9").query::<Value>(r)?;
    connect(6379, "", 0)?.set::<_, _, Value>("m9", 5)?;
    redis::pipe().atomic().incr("m9", 1).query(r)
}

fn main() {
    let password = std::env::args().nth(1).unwrap();
    let mut r = connect(6379, "", 0).unwrap();
    let new_for_100_seconds = SetOptions::default()
        .conditional_set(ExistenceCheck::NX)
        .with_expiration(SetExpiry::EX(100));
    out("set ex nx", r.set_options::<_, _, Value>("m1", "v", new_for_100_seconds));
    out("mset", r.mset::<_, _, Value>(&[("m2", 1), ("m3", 2)]));
    out("mget", r.mget::<_, Vec<Option<String>>>(&["m2", "m3", "zz"]));
    out("incrbyfloat", r.incr::<_, _, f64>("n1", 1.5));
    out("getrange", r.getrange::<_, String>("m1", 0, 0));
    out("hset", r.hset_multiple::<_, _, _, Value>("m5", &[("a", 1), ("b", 2)]));
    out("hgetall", r.hgetall::<_, BTreeMap<String, i32>>("m5"));
    out("rpush", r.rpush::<_, _, i32>("m6", &["a", "b"]));
    out("lrange", r.lrange::<_, Texts>("m6", 0, -1));
    out("lrem", r.lrem::<_, _, i32>("m6", 1, "a"));
    out("sadd", r.sadd::<_, _, i32>("m7", &["a", "b"]));
    out("smembers", r.smembers::<_, Sorted>("m7"));
    out("sinter", r.sinter::<_, Sorted>(&["m7", "m7"]));
    out("zadd", r.zadd_multiple::<_, _, _, i32>("m8", &[(1, "a"), (2, "b")]));
    out("zrange withscores", r.zrange_withscores::<_, Vec<(String, f64)>>("m8", 0, -1));
    out("zrange desc", r.zrevrange::<_, Texts>("m8", 0, -1));
    out("scan iterate", r.scan_match::<_, String>("m?").and_then(|keys| keys.collect::<RedisResult<Sorted>>()));
    out("pipeline", redis::pipe().set("m9", 1).incr("m9", 1).query::<Vec<Value>>(&mut r));
    out("transaction", redis::pipe().atomic().set("m9", 1).incr("m9", 1).query::<Vec<Value>>(&mut r));
    out("watch conflict", watch_conflict(&mut r));
    out("expireat", r.expire_at::<_, i32>("m1", 4000000000));
    out("ttl", r.ttl::<_, i64>("m1").map(|seconds| seconds > 1000));
    out("rename", r.rename::<_, _, Value>("m2", "m2b"));
    out("connect db 1", set(6379, "", 1).and_then(|_| r.get::<_, Option<String>>("d1")));
    out("connect password", set(6380, &password, 0));
    out("connect password db", set(6380, &password, 2));
    out("connect no password", set(6380, "", 0));
    out("flushdb", redis::cmd("FLUSHDB").query::<Value>(&mut r));

    for line in std::fs::read_to_string("/clients/commands.txt").unwrap().lines() {
        let (name, command) = line.split_once('\t').unwrap();
        let mut words = command.split(' ');
        let mut request = redis::cmd(words.next().unwrap());
        for word in words {
            request.arg(word);
        }
        out(name, request.query::<Value>(&mut r));
    }
}
