use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::num::NonZeroUsize;
use std::time::Duration;

use redis::{
    Client, Commands, Connection, Direction, ExistenceCheck, RedisResult, SetExpiry, SetOptions, Value,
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

const SCRIPT: &str = "return redis.call('GET', KEYS[1])";

// The first error ends the steps and becomes the whole reply.
macro_rules! steps {
    ($name:literal, $($reply:expr),+ $(,)?) => {
        out($name, (|| Ok(vec![$(format!("{:?}", $reply?)),+]))())
    };
}

fn subscribe(r: &mut Connection) -> RedisResult<String> {
    let mut connection = connect(6379, "", 0)?;
    let mut subscriber = connection.as_pubsub();
    subscriber.set_read_timeout(Some(Duration::from_secs(2)))?;
    subscriber.subscribe("ch")?;
    r.publish::<_, _, i32>("ch", "hi")?;
    subscriber.get_message()?.get_payload()
}

fn call_methods(r: &mut Connection) {
    let bytes: Vec<u8> = (0..=255).collect();
    steps!(
        "SET GET",
        r.set::<_, _, Value>("t1", "v"),
        r.set_options::<_, _, String>("t1", "w", SetOptions::default().get(true)),
        r.get::<_, String>("t1"),
    );
    steps!(
        "SET KEEPTTL PERSIST",
        r.set_ex::<_, _, Value>("t2", "v", 100),
        r.set_options::<_, _, Value>("t2", "w", SetOptions::default().with_expiration(SetExpiry::KEEPTTL)),
        r.persist::<_, bool>("t2"),
    );
    steps!(
        "GETEX",
        r.set::<_, _, Value>("t3", "v"),
        r.get_ex::<_, String>("t3", redis::Expiry::EX(100)),
        r.persist::<_, bool>("t3"),
    );
    steps!(
        "GETDEL",
        r.set::<_, _, Value>("t4", "v"),
        r.get_del::<_, Option<String>>("t4"),
        r.get_del::<_, Option<String>>("t4"),
    );
    steps!(
        "SETRANGE APPEND STRLEN",
        r.set::<_, _, Value>("t5", "hello"),
        r.setrange::<_, _, i32>("t5", 1, "XX"),
        r.append::<_, _, i32>("t5", "!"),
        r.strlen::<_, i32>("t5"),
    );
    steps!(
        "INCRBY DECRBY",
        r.incr::<_, _, i32>("t6", 5),
        r.decr::<_, _, i32>("t6", 2),
    );
    steps!(
        "MSETNX",
        r.mset_nx::<_, _, bool>(&[("t7", 1), ("t8", 2)]),
        r.mset_nx::<_, _, bool>(&[("t7", 1)]),
    );
    steps!(
        "binary value",
        r.set::<_, _, Value>("t10", &bytes),
        r.get::<_, Vec<u8>>("t10").map(|found| found == bytes),
    );
    steps!(
        "empty value",
        r.set::<_, _, Value>("t11", ""),
        r.get::<_, Option<String>>("t11"),
    );
    steps!(
        "value with spaces",
        r.set::<_, _, Value>("t12", "a b\r\nc"),
        r.get::<_, String>("t12"),
    );
    steps!(
        "EXPIRE EXPIRETIME",
        r.set::<_, _, Value>("t14", "v"),
        r.expire::<_, bool>("t14", 100),
        r.expire_at::<_, bool>("t14", 4000000000),
        r.expire_time::<_, i64>("t14"),
    );
    steps!(
        "DEL UNLINK EXISTS",
        r.mset::<_, _, Value>(&[("t15", 1), ("t16", 2)]),
        r.exists::<_, i32>(&["t15", "t16"]),
        r.del::<_, i32>("t15"),
        r.unlink::<_, i32>("t16"),
    );
    steps!(
        "TYPE RENAMENX",
        r.set::<_, _, Value>("t19", "v"),
        r.key_type::<_, String>("t19"),
        r.rename_nx::<_, _, bool>("t19", "t20"),
    );
    steps!(
        "KEYS",
        r.keys::<_, Sorted>("t1?"),
    );
    steps!(
        "OBJECT",
        r.set::<_, _, Value>("t21", "12"),
        r.object_encoding::<_, String>("t21"),
    );
    steps!(
        "HGET HSETNX",
        r.hset::<_, _, _, i32>("h1", "a", 1),
        r.hset_nx::<_, _, _, bool>("h1", "a", 2),
        r.hget::<_, _, i32>("h1", "a"),
        r.hget::<_, _, Option<i32>>("h1", "z"),
    );
    steps!(
        "HMGET",
        r.hmget::<_, _, Vec<Option<i32>>>("h1", &["a", "z"]),
    );
    steps!(
        "HEXISTS HLEN HDEL",
        r.hexists::<_, _, bool>("h1", "a"),
        r.hlen::<_, i32>("h1"),
        r.hdel::<_, _, i32>("h1", "a"),
    );
    steps!(
        "HINCRBY HINCRBYFLOAT",
        r.hincr::<_, _, _, i32>("h3", "a", 5),
        r.hincr::<_, _, _, f64>("h3", "b", 1.5),
    );
    steps!(
        "HKEYS HVALS",
        r.hset::<_, _, _, i32>("h4", "a", 1),
        r.hkeys::<_, Texts>("h4"),
        r.hvals::<_, Texts>("h4"),
    );
    steps!(
        "HEXPIRE HPERSIST",
        r.hset::<_, _, _, i32>("h6", "a", 1),
        r.hexpire::<_, _, Vec<i32>>("h6", 100, redis::ExpireOption::NONE, "a"),
        r.hpersist::<_, _, Vec<i32>>("h6", "a"),
    );
    steps!(
        "HGETDEL",
        r.hset::<_, _, _, i32>("h7", "a", 1),
        r.hget_del::<_, _, Texts>("h7", "a"),
    );
    steps!(
        "LPUSH LPOP RPOP",
        r.lpush::<_, _, i32>("l1", &["a", "b", "c"]),
        r.lpop::<_, Texts>("l1", NonZeroUsize::new(2)),
        r.rpop::<_, Option<String>>("l1", None),
        r.rpop::<_, Option<String>>("l1", None),
    );
    steps!(
        "LINDEX LSET LINSERT",
        r.rpush::<_, _, i32>("l2", &["a", "c"]),
        r.linsert_before::<_, _, _, i32>("l2", "c", "b"),
        r.lset::<_, _, Value>("l2", 0, "x"),
        r.lindex::<_, String>("l2", 0),
    );
    steps!(
        "LTRIM LLEN",
        r.rpush::<_, _, i32>("l3", &["a", "b"]),
        r.ltrim::<_, Value>("l3", 0, 0),
        r.llen::<_, i32>("l3"),
    );
    steps!(
        "LMOVE",
        r.rpush::<_, _, i32>("l4", "a"),
        r.lmove::<_, _, String>("l4", "l5", Direction::Left, Direction::Right),
    );
    steps!(
        "LPOS",
        r.rpush::<_, _, i32>("l6", &["a", "b", "a"]),
        r.lpos::<_, _, i32>("l6", "a", redis::LposOptions::default().rank(2)),
    );
    steps!(
        "LMPOP",
        r.rpush::<_, _, i32>("l7", &["a", "b"]),
        r.lmpop::<_, (String, Texts)>(1, "l7", Direction::Left, 2),
    );
    steps!(
        "SISMEMBER SMISMEMBER",
        r.sadd::<_, _, i32>("s1", "a"),
        r.sismember::<_, _, bool>("s1", "a"),
        r.smismember::<_, _, Vec<bool>>("s1", &["a", "z"]),
    );
    steps!(
        "SREM SCARD",
        r.sadd::<_, _, i32>("s2", &["a", "b"]),
        r.srem::<_, _, i32>("s2", "a"),
        r.scard::<_, i32>("s2"),
    );
    steps!(
        "SUNION SDIFF",
        r.sadd::<_, _, i32>("s3", &["a", "b"]),
        r.sadd::<_, _, i32>("s4", "b"),
        r.sunion::<_, Sorted>(&["s3", "s4"]),
        r.sdiff::<_, Sorted>(&["s3", "s4"]),
    );
    steps!(
        "SINTERSTORE",
        r.sinterstore::<_, _, i32>("s5", &["s3", "s4"]),
    );
    steps!(
        "SMOVE",
        r.sadd::<_, _, i32>("s6", "a"),
        r.smove::<_, _, _, bool>("s6", "s7", "a"),
    );
    steps!(
        "SPOP SRANDMEMBER",
        r.sadd::<_, _, i32>("s8", "a"),
        r.srandmember::<_, String>("s8"),
        r.spop::<_, Option<String>>("s8"),
        r.spop::<_, Option<String>>("s8"),
    );
    steps!(
        "ZSCORE",
        r.zadd::<_, _, _, i32>("z1", "a", 1.5),
        r.zscore::<_, _, f64>("z1", "a"),
        r.zscore::<_, _, Option<f64>>("z1", "z"),
    );
    steps!(
        "ZINCRBY",
        r.zincr::<_, _, _, f64>("z2", "a", 1.5),
    );
    steps!(
        "ZRANGEBYSCORE",
        r.zadd_multiple::<_, _, _, i32>("z3", &[(1, "a"), (2, "b"), (3, "c")]),
        r.zrangebyscore_withscores::<_, _, _, Vec<(String, f64)>>("z3", "-inf", "+inf"),
        r.zrangebyscore_limit::<_, _, _, Texts>("z3", 1, 3, 0, 1),
    );
    steps!(
        "ZRANK ZCOUNT ZCARD",
        r.zrank::<_, _, i32>("z3", "b"),
        r.zrank::<_, _, Option<i32>>("z3", "z"),
        r.zcount::<_, _, _, i32>("z3", 1, 2),
        r.zcard::<_, i32>("z3"),
    );
    steps!(
        "ZUNIONSTORE",
        r.zunionstore::<_, _, i32>("z5", &["z3", "z2"]),
    );
    steps!(
        "ZINTERSTORE",
        r.zinterstore_weights::<_, _, _, i32>("z4", &[("z3", 2), ("z2", 3)]),
        r.zscore::<_, _, f64>("z4", "a"),
    );
    steps!(
        "ZPOPMIN ZPOPMAX",
        r.zpopmin::<_, Vec<(String, f64)>>("z3", 1),
        r.zpopmax::<_, Vec<(String, f64)>>("z3", 2),
    );
    steps!(
        "ZREM ZREMRANGEBYSCORE",
        r.zadd_multiple::<_, _, _, i32>("z6", &[(1, "a"), (2, "b")]),
        r.zrem::<_, _, i32>("z6", "a"),
        r.zrembyscore::<_, _, _, i32>("z6", 0, 9),
    );
    steps!(
        "PING",
        r.ping::<String>(),
    );
    steps!(
        "EVALSHA",
        r.set::<_, _, Value>("e1", "v"),
        redis::Script::new(SCRIPT).key("e1").invoke::<String>(r),
    );
    steps!(
        "BLPOP BRPOP",
        r.rpush::<_, _, i32>("b1", &["a", "b"]),
        r.blpop::<_, (String, String)>("b1", 1.0),
        r.brpop::<_, (String, String)>("b1", 1.0),
    );
    steps!(
        "BZPOPMIN",
        r.zadd::<_, _, _, i32>("b2", "a", 1),
        r.bzpopmin::<_, (String, String, f64)>("b2", 1.0),
    );
    steps!(
        "SUBSCRIBE PUBLISH",
        subscribe(r),
    );
    steps!(
        "XADD XRANGE",
        r.xadd::<_, _, _, _, String>("x1", "1-1", &[("a", "1")]),
        r.xrange_all::<_, Value>("x1"),
    );
    steps!(
        "XGROUP",
        r.xgroup_create::<_, _, _, Value>("x1", "g", "0"),
    );
    steps!(
        "SETBIT BITCOUNT",
        r.setbit::<_, bool>("b3", 7, true),
        r.bitcount::<_, i32>("b3"),
    );
    steps!(
        "PFADD PFCOUNT",
        r.pfadd::<_, _, bool>("p1", &["a", "b"]),
        r.pfcount::<_, i32>("p1"),
    );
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
    call_methods(&mut r);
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
