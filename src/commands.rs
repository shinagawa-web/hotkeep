use std::ops::RangeInclusive;

use crate::{
    COUNT_LIMIT, Key, Outcome, SYNTAX_ERROR, clients, conditions, descriptions, find_shard,
    functions, hash_key, migrate, operating, parse_number, scripts, server, shard_count, sort,
    streams, wrong_number,
};
use KeyPlaces::{
    AfterStreams, All, AllAfterFirst, AllButLast, AllNotInMulti, AllShards, Counted, CountedPairs,
    EverySecond, First, FirstAndStored, FirstTwo, Migrated, NotInMulti, Nothing, OfSubcommand,
    Second, Sorted, TargetAndCounted, TimeoutAndCounted,
};
use Kind::{
    Blocking, Connections, Hashes, Keys, Lists, Nearby, Operating, Places, Scripts, Server, Sets,
    SortedSets, Streams, Strings,
};

const CONTAINERS: [&[u8]; 17] = [
    b"ACL",
    b"CLIENT",
    b"CLUSTER",
    b"COMMAND",
    b"COMMANDLOG",
    b"CONFIG",
    b"FUNCTION",
    b"HOTKEYS",
    b"LATENCY",
    b"MEMORY",
    b"MODULE",
    b"OBJECT",
    b"PUBSUB",
    b"SCRIPT",
    b"SLOWLOG",
    b"XGROUP",
    b"XINFO",
];
const MANY: usize = usize::MAX;
const WITHOUT_KEY: [&[u8]; 5] = [b"DOCTOR", b"HELP", b"MALLOC-STATS", b"PURGE", b"STATS"];
pub const TAKE_NO_KEYS: [&[u8]; 4] = [b"CLUSTERSCAN", b"SPUBLISH", b"SSUBSCRIBE", b"SUNSUBSCRIBE"];
const NO_KEYS: &str = "-ERR numkeys should be greater than 0\r\n";
const BAD_COUNT: &str = "-ERR invalid numkeys value or out of range\r\n";
const UNKNOWN: &str = "-ERR Invalid command specified\r\n";
const WITHOUT_KEYS: &str = "-ERR The command has no key arguments\r\n";
const WRONG_LENGTH: &str = "-ERR Invalid number of arguments specified for command\r\n";
const WRONG_COUNT: &str = "-ERR Invalid arguments specified for command\r\n";

pub enum Kind {
    Connections,
    Keys,
    Strings,
    Hashes,
    Lists,
    Sets,
    SortedSets,
    Streams,
    Places,
    Nearby,
    Server,
    Operating,
    Blocking,
    Scripts,
}

pub enum KeyPlaces {
    Nothing,
    First,
    FirstAndStored,
    FirstTwo,
    All,
    AllAfterFirst,
    AllButLast,
    EverySecond,
    Counted,
    CountedPairs,
    TargetAndCounted,
    TimeoutAndCounted,
    AllShards,
    Sorted,
    Migrated,
    NotInMulti,
    AllNotInMulti,
    AfterStreams,
    OfSubcommand,
    Second,
}

pub enum Shards {
    All,
    Certain(Vec<usize>),
    Nowhere,
}

impl Shards {
    pub fn of(keys: impl Iterator<Item = impl AsRef<[u8]>>) -> Shards {
        let shards = keys.map(|key| find_shard(hash_key(key.as_ref())));
        let shards: Vec<_> = shards.collect();
        if shards.is_empty() {
            Shards::Nowhere
        } else {
            Shards::Certain(shards)
        }
    }

    pub fn list(self) -> Vec<usize> {
        match self {
            Shards::All => (0..shard_count()).collect(),
            shards => shards.certain(),
        }
    }

    pub fn certain(self) -> Vec<usize> {
        match self {
            Shards::Certain(shards) => shards,
            _ => Vec::new(),
        }
    }
}

pub type Command = (Kind, RangeInclusive<usize>, KeyPlaces);

macro_rules! commands {
    ($($name:literal => $command:expr,)*) => {
        pub const NAMES: &[&[u8]] = &[$($name),*];

        pub fn find(name: &[u8]) -> Option<Command> {
            Some(match name {
                $($name => $command,)*
                _ => return None,
            })
        }
    };
}

commands! {
        b"AUTH" => (Connections, 2..=MANY, Nothing),
        b"CLIENT" => (Connections, 2..=MANY, Nothing),
        b"DISCARD" => (Connections, 1..=1, NotInMulti),
        b"ECHO" => (Connections, 2..=2, Nothing),
        b"EXEC" => (Connections, 1..=MANY, NotInMulti),
        b"FAILOVER" => (Connections, 1..=MANY, Nothing),
        b"HELLO" => (Connections, 1..=MANY, Nothing),
        b"INFO" => (Connections, 1..=MANY, Nothing),
        b"MULTI" => (Connections, 1..=1, NotInMulti),
        b"PING" => (Connections, 1..=MANY, Nothing),
        b"PSUBSCRIBE" => (Connections, 2..=MANY, Nothing),
        b"PUBLISH" => (Connections, 3..=3, Nothing),
        b"PUNSUBSCRIBE" => (Connections, 1..=MANY, Nothing),
        b"QUIT" => (Connections, 1..=MANY, NotInMulti),
        b"REPLICAOF" => (Connections, 3..=3, Nothing),
        b"RESET" => (Connections, 1..=1, NotInMulti),
        b"ROLE" => (Connections, 1..=1, Nothing),
        b"SELECT" => (Connections, 2..=2, Nothing),
        b"SLAVEOF" => (Connections, 3..=3, Nothing),
        b"SPUBLISH" => (Connections, 3..=3, First),
        b"SSUBSCRIBE" => (Connections, 2..=MANY, All),
        b"SUBSCRIBE" => (Connections, 2..=MANY, Nothing),
        b"SUNSUBSCRIBE" => (Connections, 1..=MANY, All),
        b"UNSUBSCRIBE" => (Connections, 1..=MANY, Nothing),
        b"UNWATCH" => (Connections, 1..=1, Nothing),
        b"WAIT" => (Connections, 3..=3, Nothing),
        b"WATCH" => (Connections, 2..=MANY, AllNotInMulti),

        b"COPY" => (Keys, 3..=MANY, FirstTwo),
        b"CLUSTERSCAN" => (Keys, 2..=MANY, First),
        b"DBSIZE" => (Keys, 1..=1, AllShards),
        b"DEL" => (Keys, 2..=MANY, All),
        b"DUMP" => (Keys, 2..=2, First),
        b"EXISTS" => (Keys, 2..=MANY, All),
        b"EXPIRE" => (Keys, 3..=MANY, First),
        b"EXPIREAT" => (Keys, 3..=MANY, First),
        b"EXPIRETIME" => (Keys, 2..=2, First),
        b"FLUSHALL" => (Keys, 1..=MANY, AllShards),
        b"FLUSHDB" => (Keys, 1..=MANY, AllShards),
        b"KEYS" => (Keys, 2..=2, AllShards),
        b"MIGRATE" => (Keys, 6..=MANY, Migrated),
        b"MOVE" => (Keys, 3..=MANY, First),
        b"PERSIST" => (Keys, 2..=2, First),
        b"PEXPIRE" => (Keys, 3..=MANY, First),
        b"PEXPIREAT" => (Keys, 3..=MANY, First),
        b"PEXPIRETIME" => (Keys, 2..=2, First),
        b"PTTL" => (Keys, 2..=2, First),
        b"RANDOMKEY" => (Keys, 1..=1, AllShards),
        b"RENAME" => (Keys, 3..=3, FirstTwo),
        b"RENAMENX" => (Keys, 3..=3, FirstTwo),
        b"RESTORE" => (Keys, 4..=MANY, First),
        b"RESTORE-ASKING" => (Keys, 4..=MANY, First),
        b"SCAN" => (Keys, 2..=MANY, AllShards),
        b"SORT" => (Keys, 2..=MANY, Sorted),
        b"SORT_RO" => (Keys, 2..=MANY, Sorted),
        b"SWAPDB" => (Keys, 3..=3, AllShards),
        b"TOUCH" => (Keys, 2..=MANY, All),
        b"TTL" => (Keys, 2..=2, First),
        b"TYPE" => (Keys, 2..=2, First),
        b"UNLINK" => (Keys, 2..=MANY, All),

        b"APPEND" => (Strings, 3..=3, First),
        b"BITCOUNT" => (Strings, 2..=MANY, First),
        b"BITFIELD" => (Strings, 2..=MANY, First),
        b"BITFIELD_RO" => (Strings, 2..=MANY, First),
        b"BITOP" => (Strings, 4..=MANY, AllAfterFirst),
        b"BITPOS" => (Strings, 3..=MANY, First),
        b"DECR" => (Strings, 2..=2, First),
        b"DECRBY" => (Strings, 3..=3, First),
        b"DELEX" => (Strings, 4..=4, First),
        b"DELIFEQ" => (Strings, 3..=3, First),
        b"GET" => (Strings, 2..=2, First),
        b"GETBIT" => (Strings, 3..=3, First),
        b"GETDEL" => (Strings, 2..=2, First),
        b"GETEX" => (Strings, 2..=MANY, First),
        b"GETRANGE" => (Strings, 4..=4, First),
        b"GETSET" => (Strings, 3..=3, First),
        b"INCR" => (Strings, 2..=2, First),
        b"INCRBY" => (Strings, 3..=3, First),
        b"INCRBYFLOAT" => (Strings, 3..=3, First),
        b"INCREX" => (Strings, 2..=MANY, First),
        b"LCS" => (Strings, 3..=MANY, FirstTwo),
        b"MGET" => (Strings, 2..=MANY, All),
        b"MSET" => (Strings, 3..=MANY, EverySecond),
        b"MSETEX" => (Strings, 4..=MANY, CountedPairs),
        b"MSETNX" => (Strings, 3..=MANY, EverySecond),
        b"PFADD" => (Strings, 2..=MANY, First),
        b"PFCOUNT" => (Strings, 2..=MANY, All),
        b"PFDEBUG" => (Strings, 3..=3, Second),
        b"PFMERGE" => (Strings, 2..=MANY, All),
        b"PFSELFTEST" => (Strings, 1..=1, Nothing),
        b"PSETEX" => (Strings, 4..=4, First),
        b"SET" => (Strings, 3..=MANY, First),
        b"SETBIT" => (Strings, 4..=4, First),
        b"SETEX" => (Strings, 4..=4, First),
        b"SETNX" => (Strings, 3..=3, First),
        b"SETRANGE" => (Strings, 4..=4, First),
        b"STRLEN" => (Strings, 2..=2, First),
        b"SUBSTR" => (Strings, 4..=4, First),

        b"HDEL" => (Hashes, 3..=MANY, First),
        b"HEXISTS" => (Hashes, 3..=3, First),
        b"HEXPIRE" => (Hashes, 6..=MANY, First),
        b"HEXPIREAT" => (Hashes, 6..=MANY, First),
        b"HEXPIRETIME" => (Hashes, 5..=MANY, First),
        b"HGET" => (Hashes, 3..=3, First),
        b"HGETALL" => (Hashes, 2..=2, First),
        b"HGETDEL" => (Hashes, 5..=MANY, First),
        b"HGETEX" => (Hashes, 5..=MANY, First),
        b"HINCRBY" => (Hashes, 4..=4, First),
        b"HINCRBYFLOAT" => (Hashes, 4..=4, First),
        b"HKEYS" => (Hashes, 2..=2, First),
        b"HLEN" => (Hashes, 2..=2, First),
        b"HMGET" => (Hashes, 3..=MANY, First),
        b"HMSET" => (Hashes, 4..=MANY, First),
        b"HPERSIST" => (Hashes, 5..=MANY, First),
        b"HPEXPIRE" => (Hashes, 6..=MANY, First),
        b"HPEXPIREAT" => (Hashes, 6..=MANY, First),
        b"HPEXPIRETIME" => (Hashes, 5..=MANY, First),
        b"HPTTL" => (Hashes, 5..=MANY, First),
        b"HRANDFIELD" => (Hashes, 2..=MANY, First),
        b"HSCAN" => (Hashes, 3..=MANY, First),
        b"HSET" => (Hashes, 4..=MANY, First),
        b"HSETEX" => (Hashes, 6..=MANY, First),
        b"HSETNX" => (Hashes, 4..=4, First),
        b"HSTRLEN" => (Hashes, 3..=3, First),
        b"HTTL" => (Hashes, 5..=MANY, First),
        b"HVALS" => (Hashes, 2..=2, First),
        b"PHDEL" => (Hashes, 3..=MANY, First),
        b"PHGET" => (Hashes, 4..=MANY, First),
        b"PHGETALL" => (Hashes, 3..=3, First),
        b"PHMGET" => (Hashes, 6..=MANY, First),
        b"PHMSET" => (Hashes, 7..=MANY, First),
        b"PHPATHCOUNT" => (Hashes, 2..=MANY, First),
        b"PHPATHDEL" => (Hashes, 3..=MANY, First),
        b"PHPATHEXISTS" => (Hashes, 3..=3, First),
        b"PHPATHSCAN" => (Hashes, 3..=MANY, First),
        b"PHPREFIXES" => (Hashes, 3..=MANY, First),
        b"PHSCAN" => (Hashes, 4..=MANY, First),
        b"PHSET" => (Hashes, 7..=MANY, First),

        b"LINDEX" => (Lists, 3..=3, First),
        b"LINSERT" => (Lists, 5..=5, First),
        b"LLEN" => (Lists, 2..=2, First),
        b"LMOVE" => (Lists, 5..=5, FirstTwo),
        b"LMPOP" => (Lists, 4..=MANY, Counted),
        b"LPOP" => (Lists, 2..=MANY, First),
        b"LPOS" => (Lists, 3..=MANY, First),
        b"LPUSH" => (Lists, 3..=MANY, First),
        b"LPUSHX" => (Lists, 3..=MANY, First),
        b"LRANGE" => (Lists, 4..=4, First),
        b"LREM" => (Lists, 4..=4, First),
        b"LSET" => (Lists, 4..=4, First),
        b"LTRIM" => (Lists, 4..=4, First),
        b"RPOP" => (Lists, 2..=MANY, First),
        b"RPOPLPUSH" => (Lists, 3..=3, FirstTwo),
        b"RPUSH" => (Lists, 3..=MANY, First),
        b"RPUSHX" => (Lists, 3..=MANY, First),

        b"SADD" => (Sets, 3..=MANY, First),
        b"SCARD" => (Sets, 2..=2, First),
        b"SDIFF" => (Sets, 2..=MANY, All),
        b"SDIFFSTORE" => (Sets, 3..=MANY, All),
        b"SINTER" => (Sets, 2..=MANY, All),
        b"SINTERCARD" => (Sets, 3..=MANY, Counted),
        b"SINTERSTORE" => (Sets, 3..=MANY, All),
        b"SISMEMBER" => (Sets, 3..=MANY, First),
        b"SMEMBERS" => (Sets, 2..=2, First),
        b"SMISMEMBER" => (Sets, 3..=MANY, First),
        b"SMOVE" => (Sets, 4..=4, FirstTwo),
        b"SPOP" => (Sets, 2..=MANY, First),
        b"SRANDMEMBER" => (Sets, 2..=MANY, First),
        b"SREM" => (Sets, 3..=MANY, First),
        b"SSCAN" => (Sets, 3..=MANY, First),
        b"SUNION" => (Sets, 2..=MANY, All),
        b"SUNIONSTORE" => (Sets, 3..=MANY, All),

        b"ZADD" => (SortedSets, 4..=MANY, First),
        b"ZCARD" => (SortedSets, 2..=2, First),
        b"ZCOUNT" => (SortedSets, 4..=4, First),
        b"ZDIFF" => (SortedSets, 3..=MANY, Counted),
        b"ZDIFFSTORE" => (SortedSets, 4..=MANY, TargetAndCounted),
        b"ZINCRBY" => (SortedSets, 4..=4, First),
        b"ZINTER" => (SortedSets, 3..=MANY, Counted),
        b"ZINTERCARD" => (SortedSets, 3..=MANY, Counted),
        b"ZINTERSTORE" => (SortedSets, 4..=MANY, TargetAndCounted),
        b"ZLEXCOUNT" => (SortedSets, 4..=4, First),
        b"ZMPOP" => (SortedSets, 4..=MANY, Counted),
        b"ZMSCORE" => (SortedSets, 3..=MANY, First),
        b"ZPOPMAX" => (SortedSets, 2..=MANY, First),
        b"ZPOPMIN" => (SortedSets, 2..=MANY, First),
        b"ZRANDMEMBER" => (SortedSets, 2..=MANY, First),
        b"ZRANGE" => (SortedSets, 4..=MANY, First),
        b"ZRANGEBYLEX" => (SortedSets, 4..=MANY, First),
        b"ZRANGEBYSCORE" => (SortedSets, 4..=MANY, First),
        b"ZRANGESTORE" => (SortedSets, 5..=MANY, FirstTwo),
        b"ZRANK" => (SortedSets, 3..=MANY, First),
        b"ZREM" => (SortedSets, 3..=MANY, First),
        b"ZREMRANGEBYLEX" => (SortedSets, 4..=4, First),
        b"ZREMRANGEBYRANK" => (SortedSets, 4..=4, First),
        b"ZREMRANGEBYSCORE" => (SortedSets, 4..=4, First),
        b"ZREVRANGE" => (SortedSets, 4..=MANY, First),
        b"ZREVRANGEBYLEX" => (SortedSets, 4..=MANY, First),
        b"ZREVRANGEBYSCORE" => (SortedSets, 4..=MANY, First),
        b"ZREVRANK" => (SortedSets, 3..=MANY, First),
        b"ZSCAN" => (SortedSets, 3..=MANY, First),
        b"ZSCORE" => (SortedSets, 3..=3, First),
        b"ZUNION" => (SortedSets, 3..=MANY, Counted),
        b"ZUNIONSTORE" => (SortedSets, 4..=MANY, TargetAndCounted),

        b"XACK" => (Streams, 4..=MANY, First),
        b"XACKDEL" => (Streams, 6..=MANY, First),
        b"XADD" => (Streams, 5..=MANY, First),
        b"XAUTOCLAIM" => (Streams, 6..=MANY, First),
        b"XCLAIM" => (Streams, 6..=MANY, First),
        b"XDEL" => (Streams, 3..=MANY, First),
        b"XDELEX" => (Streams, 5..=MANY, First),
        b"XGROUP" => (Streams, 2..=MANY, OfSubcommand),
        b"XINFO" => (Streams, 2..=MANY, OfSubcommand),
        b"XLEN" => (Streams, 2..=2, First),
        b"XPENDING" => (Streams, 3..=MANY, First),
        b"XRANGE" => (Streams, 4..=MANY, First),
        b"XREVRANGE" => (Streams, 4..=MANY, First),
        b"XSETID" => (Streams, 3..=MANY, First),
        b"XTRIM" => (Streams, 4..=MANY, First),

        b"GEOADD" => (Places, 5..=MANY, First),
        b"GEODIST" => (Places, 4..=MANY, First),
        b"GEOHASH" => (Places, 2..=MANY, First),
        b"GEOPOS" => (Places, 2..=MANY, First),

        b"GEORADIUS" => (Nearby, 6..=MANY, FirstAndStored),
        b"GEORADIUSBYMEMBER" => (Nearby, 5..=MANY, FirstAndStored),
        b"GEORADIUSBYMEMBER_RO" => (Nearby, 5..=MANY, First),
        b"GEORADIUS_RO" => (Nearby, 6..=MANY, First),
        b"GEOSEARCH" => (Nearby, 7..=MANY, First),
        b"GEOSEARCHSTORE" => (Nearby, 8..=MANY, FirstTwo),

        b"ACL" => (Server, 2..=MANY, Nothing),
        b"ASKING" => (Server, 1..=1, Nothing),
        b"CLUSTER" => (Server, 2..=MANY, AllShards),
        b"COMMAND" => (Server, 1..=MANY, Nothing),
        b"CONFIG" => (Server, 2..=MANY, Nothing),
        b"FUNCTION" => (Server, 2..=MANY, Nothing),
        b"LASTSAVE" => (Server, 1..=1, Nothing),
        b"MEMORY" => (Server, 2..=MANY, OfSubcommand),
        b"OBJECT" => (Server, 2..=MANY, OfSubcommand),
        b"PUBSUB" => (Server, 2..=MANY, Nothing),
        b"READONLY" => (Server, 1..=1, Nothing),
        b"READWRITE" => (Server, 1..=1, Nothing),
        b"SCRIPT" => (Server, 2..=MANY, Nothing),
        b"TIME" => (Server, 1..=1, Nothing),

        b"BGREWRITEAOF" => (Operating, 1..=1, Nothing),
        b"BGSAVE" => (Operating, 1..=MANY, Nothing),
        b"COMMANDLOG" => (Operating, 2..=MANY, Nothing),
        b"DEBUG" => (Operating, 2..=MANY, AllShards),
        b"HOTKEYS" => (Operating, 2..=MANY, Nothing),
        b"LATENCY" => (Operating, 2..=MANY, Nothing),
        b"LOLWUT" => (Operating, 1..=MANY, Nothing),
        b"MODULE" => (Operating, 2..=MANY, Nothing),
        b"MONITOR" => (Operating, 1..=1, Nothing),
        b"SAVE" => (Operating, 1..=1, NotInMulti),
        b"SHUTDOWN" => (Operating, 1..=MANY, NotInMulti),
        b"SLOWLOG" => (Operating, 2..=MANY, Nothing),
        b"WAITAOF" => (Operating, 4..=4, Nothing),

        b"BLMOVE" => (Blocking, 6..=6, FirstTwo),
        b"BLMPOP" => (Blocking, 5..=MANY, TimeoutAndCounted),
        b"BLPOP" => (Blocking, 3..=MANY, AllButLast),
        b"BRPOP" => (Blocking, 3..=MANY, AllButLast),
        b"BRPOPLPUSH" => (Blocking, 4..=4, FirstTwo),
        b"BZMPOP" => (Blocking, 5..=MANY, TimeoutAndCounted),
        b"BZPOPMAX" => (Blocking, 3..=MANY, AllButLast),
        b"BZPOPMIN" => (Blocking, 3..=MANY, AllButLast),
        b"XREAD" => (Blocking, 4..=MANY, AfterStreams),
        b"XREADGROUP" => (Blocking, 7..=MANY, AfterStreams),

        b"EVAL" => (Scripts, 3..=MANY, TimeoutAndCounted),
        b"EVALSHA" => (Scripts, 3..=MANY, TimeoutAndCounted),
        b"EVALSHA_RO" => (Scripts, 3..=MANY, TimeoutAndCounted),
        b"EVAL_RO" => (Scripts, 3..=MANY, TimeoutAndCounted),
        b"FCALL" => (Scripts, 3..=MANY, TimeoutAndCounted),
        b"FCALL_RO" => (Scripts, 3..=MANY, TimeoutAndCounted),
}

pub fn split_keys<'a>(
    count: &[u8],
    arguments: &'a [Key],
    too_few: &'static str,
) -> Outcome<(&'a [Key], &'a [Key])> {
    let count = parse_number(count, 1..=i64::MAX).ok_or(NO_KEYS)?;
    arguments.split_at_checked(count as usize).ok_or(too_few)
}

fn find_counted(words: &[Key]) -> Option<&[Key]> {
    Some(split_keys(&words[0], &words[1..], "").ok()?.0)
}

fn find_paired(words: &[Key]) -> Option<&[Key]> {
    let count = parse_number(&words[0], 1..=COUNT_LIMIT)? as usize;
    words.get(1..count * 2)
}

pub fn count_pair_words(count: &[u8], words: &[Key]) -> Outcome<usize> {
    let count = parse_number(count, 1..=COUNT_LIMIT).ok_or(BAD_COUNT)?;
    let length = count as usize * 2;
    (length <= words.len())
        .then_some(length)
        .ok_or(SYNTAX_ERROR)
}

fn check_subcommand(kind: &Kind, name: &[u8], request: &[Key]) -> Result<(), Vec<u8>> {
    match (kind, request) {
        (Operating, _) => operating::check(name, request),
        _ if matches!(kind, Server) || matches!(name, b"XGROUP" | b"XINFO") => {
            server::check(name, request)
        }
        (_, [_, subcommand, ..]) if name == b"CLIENT" => {
            clients::check(subcommand, request.len()).map(drop)
        }
        _ => Ok(()),
    }
}

/// The error that the command gives for its number of words or its subcommand.
pub fn find_mistake(name: &[u8], request: &[Key]) -> Option<Vec<u8>> {
    let (kind, lengths, _) = find(name)?;
    if lengths.contains(&request.len()) {
        return check_subcommand(&kind, name, request).err();
    }
    let mut error = Vec::new();
    wrong_number(name, &mut error);
    Some(error)
}

fn find_valid(name: &[u8], request: &[Key]) -> Option<KeyPlaces> {
    let (kind, lengths, places) = find(name)?;
    let is_valid =
        lengths.contains(&request.len()) && check_subcommand(&kind, name, request).is_ok();
    is_valid.then_some(places)
}

pub fn has_subcommands(name: &[u8]) -> bool {
    CONTAINERS.contains(&name)
}

pub fn has_one_key(name: &[u8]) -> bool {
    matches!(find(name), Some((_, _, First))) && name != b"MOVE"
}

pub fn show_name(name: &[u8], request: &[Key]) -> Vec<u8> {
    let has_subcommand = has_subcommands(name) && request.len() > 1;
    let words = &request[..request.len().min(1 + usize::from(has_subcommand))];
    let is_shown = find(name).is_some() && (!has_subcommand || is_known(request));
    let shown = words[..words.len() * usize::from(is_shown)].join(&b'|');
    shown.to_ascii_lowercase()
}

pub fn is_known(request: &[Key]) -> bool {
    let name = request[0].to_ascii_uppercase();
    find(&name).is_some() && find_unknown(&name, request).is_none()
}

pub fn find_unknown(name: &[u8], request: &[Key]) -> Option<Vec<u8>> {
    let (kind, lengths, _) = find(name)?;
    let has_room = lengths.contains(&request.len());
    let error = has_room.then(|| check_subcommand(&kind, name, request).err())??;
    let is_unknown = error.starts_with(b"-ERR unknown subcommand");
    is_unknown.then_some(error)
}

pub fn is_valid(name: &[u8], request: &[Key]) -> bool {
    find_valid(name, request).is_some()
}

pub fn is_write(name: &[u8]) -> bool {
    matches!(
        name,
        b"COPY"
            | b"DEL"
            | b"EXPIRE"
            | b"EXPIREAT"
            | b"FLUSHALL"
            | b"FLUSHDB"
            | b"MIGRATE"
            | b"MOVE"
            | b"PERSIST"
            | b"PEXPIRE"
            | b"PEXPIREAT"
            | b"RENAME"
            | b"RENAMENX"
            | b"RESTORE"
            | b"RESTORE-ASKING"
            | b"SORT"
            | b"SWAPDB"
            | b"UNLINK"
            | b"APPEND"
            | b"BITFIELD"
            | b"BITOP"
            | b"DECR"
            | b"DECRBY"
            | b"DELEX"
            | b"DELIFEQ"
            | b"GETDEL"
            | b"GETEX"
            | b"GETSET"
            | b"INCR"
            | b"INCRBY"
            | b"INCRBYFLOAT"
            | b"INCREX"
            | b"MSET"
            | b"MSETEX"
            | b"MSETNX"
            | b"PFADD"
            | b"PFDEBUG"
            | b"PFMERGE"
            | b"PSETEX"
            | b"SET"
            | b"SETBIT"
            | b"SETEX"
            | b"SETNX"
            | b"SETRANGE"
            | b"HDEL"
            | b"HEXPIRE"
            | b"HEXPIREAT"
            | b"HGETDEL"
            | b"HGETEX"
            | b"HINCRBY"
            | b"HINCRBYFLOAT"
            | b"HMSET"
            | b"HPERSIST"
            | b"HPEXPIRE"
            | b"HPEXPIREAT"
            | b"HSET"
            | b"HSETEX"
            | b"HSETNX"
            | b"LINSERT"
            | b"LMOVE"
            | b"LMPOP"
            | b"LPOP"
            | b"LPUSH"
            | b"LPUSHX"
            | b"LREM"
            | b"LSET"
            | b"LTRIM"
            | b"RPOP"
            | b"RPOPLPUSH"
            | b"RPUSH"
            | b"RPUSHX"
            | b"SADD"
            | b"SDIFFSTORE"
            | b"SINTERSTORE"
            | b"SMOVE"
            | b"SPOP"
            | b"SREM"
            | b"SUNIONSTORE"
            | b"ZADD"
            | b"ZDIFFSTORE"
            | b"ZINCRBY"
            | b"ZINTERSTORE"
            | b"ZMPOP"
            | b"ZPOPMAX"
            | b"ZPOPMIN"
            | b"ZRANGESTORE"
            | b"ZREM"
            | b"ZREMRANGEBYLEX"
            | b"ZREMRANGEBYRANK"
            | b"ZREMRANGEBYSCORE"
            | b"ZUNIONSTORE"
            | b"GEOADD"
            | b"GEORADIUS"
            | b"GEORADIUSBYMEMBER"
            | b"GEOSEARCHSTORE"
            | b"BLMOVE"
            | b"BLMPOP"
            | b"BLPOP"
            | b"BRPOP"
            | b"BRPOPLPUSH"
            | b"BZMPOP"
            | b"BZPOPMAX"
            | b"BZPOPMIN"
            | b"PHDEL"
            | b"PHMSET"
            | b"PHPATHDEL"
            | b"PHSET"
            | b"XACK"
            | b"XACKDEL"
            | b"XADD"
            | b"XAUTOCLAIM"
            | b"XCLAIM"
            | b"XDEL"
            | b"XDELEX"
            | b"XGROUP"
            | b"XREADGROUP"
            | b"XSETID"
            | b"XTRIM"
    )
}

pub fn is_help(name: &[u8], request: &[Key]) -> bool {
    has_subcommands(name) && request.len() == 2 && request[1].eq_ignore_ascii_case(b"HELP")
}

fn adds_data(name: &[u8], request: &[Key]) -> bool {
    let is_one = |words: &[&[u8]]| {
        words
            .iter()
            .any(|word| request[1].eq_ignore_ascii_case(word))
    };
    match name {
        b"APPEND" | b"BITFIELD" | b"BITOP" | b"COPY" | b"DECR" | b"DECRBY" | b"GEOADD"
        | b"GEORADIUS" | b"GEORADIUSBYMEMBER" | b"GEOSEARCHSTORE" | b"GETSET" | b"HINCRBY"
        | b"HINCRBYFLOAT" | b"HMSET" | b"HSET" | b"HSETEX" | b"HSETNX" | b"INCR" | b"INCRBY"
        | b"INCRBYFLOAT" | b"INCREX" | b"LINSERT" | b"LMOVE" | b"LPUSH" | b"LPUSHX" | b"LSET"
        | b"MSET" | b"MSETEX" | b"MSETNX" | b"PFADD" | b"PFDEBUG" | b"PFMERGE" | b"PHMSET"
        | b"PHSET" | b"PSETEX" | b"RESTORE" | b"RESTORE-ASKING" | b"RPOPLPUSH" | b"RPUSH"
        | b"RPUSHX" | b"SADD" | b"SDIFFSTORE" | b"SET" | b"SETBIT" | b"SETEX" | b"SETNX"
        | b"SETRANGE" | b"SINTERSTORE" | b"SORT" | b"SUNIONSTORE" | b"XADD" | b"XSETID"
        | b"ZADD" | b"ZDIFFSTORE" | b"ZINCRBY" | b"ZINTERSTORE" | b"ZRANGESTORE"
        | b"ZUNIONSTORE" | b"BLMOVE" | b"BRPOPLPUSH" => true,
        b"XGROUP" => is_one(&[b"CREATE", b"CREATECONSUMER"]),
        b"FUNCTION" => is_one(&[b"LOAD", b"RESTORE"]),
        b"SCRIPT" => is_one(&[b"LOAD"]),
        b"EVAL" | b"EVAL_RO" | b"EVALSHA" | b"EVALSHA_RO" | b"FCALL" | b"FCALL_RO" => {
            scripts::adds_data(name, &request[1])
        }
        _ => false,
    }
}

pub fn needs_room(name: &[u8], request: &[Key]) -> bool {
    find_valid(name, request).is_some() && adds_data(name, request)
}

pub fn names_channels(name: &[u8]) -> bool {
    matches!(name, b"SPUBLISH" | b"SSUBSCRIBE" | b"SUNSUBSCRIBE")
}

pub fn is_for_channels(name: &[u8]) -> bool {
    let names = [&b"PUBLISH"[..], b"SPUBLISH", b"PUBSUB"];
    names.contains(&name) || name.ends_with(b"SUBSCRIBE")
}

pub fn is_script(name: &[u8]) -> bool {
    name.starts_with(b"EVAL") || name.starts_with(b"FCALL")
}

fn flushes_slot(name: &[u8], request: &[Key]) -> bool {
    let is_flush = |word: &Key| word.eq_ignore_ascii_case(b"FLUSHSLOT");
    (name == b"CLUSTER") && request.get(1).is_some_and(is_flush)
}

pub fn changes_keys(name: &[u8], request: &[Key]) -> bool {
    is_write(name) || flushes_slot(name, request)
}

pub fn is_valid_write(name: &[u8], request: &[Key]) -> bool {
    let is_change = changes_keys(name, request) || functions::is_change(name, request);
    is_change && find_valid(name, request).is_some()
}

pub fn is_valid_read(name: &[u8], request: &[Key]) -> bool {
    let shown = show_name(name, request);
    descriptions::has_flag(&String::from_utf8_lossy(&shown), "readonly")
        && find_valid(name, request).is_some()
}

pub fn runs_when(state: &str, name: &[u8], request: &[Key]) -> bool {
    let shown = show_name(name, request);
    shown.is_empty() || descriptions::has_flag(&String::from_utf8_lossy(&shown), state)
}

pub fn is_refused_to_listeners(name: &[u8], request: &[Key]) -> bool {
    let is_allowed = matches!(
        name,
        b"SUBSCRIBE"
            | b"PSUBSCRIBE"
            | b"SSUBSCRIBE"
            | b"UNSUBSCRIBE"
            | b"PUNSUBSCRIBE"
            | b"SUNSUBSCRIBE"
            | b"PING"
            | b"QUIT"
            | b"RESET"
    );
    !is_allowed && find_valid(name, request).is_some()
}

fn find_stored<'a>(name: &[u8], request: &'a [Key]) -> &'a [Key] {
    let mut rest = match name {
        b"SORT_RO" => &[],
        b"SORT" => &request[2..],
        _ => &request[5..],
    };
    let mut target = &[][..];
    while let [option, after @ ..] = rest {
        let used = match (name, &*option.to_ascii_uppercase()) {
            (b"SORT", b"LIMIT") => 2,
            (b"SORT", b"BY" | b"GET") => 1,
            (_, b"STORE") | (b"GEORADIUS" | b"GEORADIUSBYMEMBER", b"STOREDIST") => {
                target = after.get(..1).unwrap_or(target);
                1
            }
            _ => 0,
        };
        rest = after.get(used..).unwrap_or_default();
    }
    target
}

fn find_keys<'a>(
    name: &[u8],
    request: &'a [Key],
    places: &KeyPlaces,
) -> Option<impl Iterator<Item = &'a Key> + use<'a>> {
    let (first, rest, step) = match places {
        Nothing | AllShards | NotInMulti => (&[][..], &[][..], 1),
        First => (&request[1..2], &[][..], 1),
        Second => (&request[2..3], &[][..], 1),
        OfSubcommand => (request.get(2..3).unwrap_or_default(), &[][..], 1),
        FirstTwo => (&request[1..3], &[][..], 1),
        All | AllNotInMulti => (&request[1..], &[][..], 1),
        AllAfterFirst => (&request[2..], &[][..], 1),
        AllButLast => (&request[1..request.len() - 1], &[][..], 1),
        EverySecond => (&[][..], &request[1..], 2),
        Counted => (find_counted(&request[1..])?, &[][..], 1),
        TimeoutAndCounted => (find_counted(&request[2..])?, &[][..], 1),
        AfterStreams => (streams::find_keys(request)?, &[][..], 1),
        CountedPairs => (&[][..], find_paired(&request[1..])?, 2),
        TargetAndCounted => (&request[1..2], find_counted(&request[2..])?, 1),
        Migrated => (migrate::find_keys(request), &[][..], 1),
        FirstAndStored | Sorted => (&request[1..2], find_stored(name, request), 1),
    };
    Some(first.iter().chain(rest.iter().step_by(step)))
}

pub fn find_valid_keys<'a>(
    name: &[u8],
    request: &'a [Key],
) -> Option<impl Iterator<Item = &'a Key> + use<'a>> {
    let places = find_valid(name, request)?;
    let is_whole =
        !matches!(places, CountedPairs) || count_pair_words(&request[1], &request[2..]).is_ok();
    find_keys(name, request, &places).filter(|_| is_whole)
}

pub fn find_shards(name: &[u8], request: &[Key]) -> Option<Shards> {
    let places = find_valid(name, request)?;
    Some(match places {
        NotInMulti | AllNotInMulti => return None,
        _ if clients::is_reply(name, request) => return None,
        AllShards => Shards::All,
        First if name == b"CLUSTERSCAN" => Shards::All,
        TimeoutAndCounted if is_script(name) => Shards::All,
        Sorted if sort::reads_other_keys(name, &request[1], &request[2..]) => Shards::All,
        _ => find_keys(name, request, &places).map_or(Shards::Nowhere, Shards::of),
    })
}

fn has_valid_options(name: &[u8], request: &[Key], places: &KeyPlaces) -> bool {
    match places {
        AfterStreams => streams::read_streams(name, request).is_ok(),
        Migrated => migrate::read(request).is_ok(),
        _ => true,
    }
}

pub fn show_keys(request: &[Key]) -> Outcome<Vec<&Key>> {
    let name = request[0].to_ascii_uppercase();
    match list_keys(request) {
        Ok(_) | Err(WRONG_COUNT) if matches!(find(&name), Some((_, _, AfterStreams))) => {
            let keys = streams::show_keys(&name, request).ok_or(WRONG_COUNT)?;
            Ok(keys.iter().collect())
        }
        Ok(_) | Err(WRONG_COUNT) if name == b"MIGRATE" => {
            let keys = migrate::show_keys(request).ok_or(WRONG_COUNT)?;
            Ok(keys.iter().collect())
        }
        keys => keys,
    }
}

fn only_reads_fields(mut words: &[Key]) -> bool {
    while let [word, after @ ..] = words {
        let used = match &*word.to_ascii_uppercase() {
            b"GET" => 2,
            b"OVERFLOW" => 1,
            _ => return false,
        };
        let Some(rest) = after.get(used..) else {
            return false;
        };
        words = rest;
    }
    true
}

pub fn find_changed_flags(request: &[Key]) -> Option<&'static str> {
    let has_get = |words: &[Key]| words.iter().any(|word| word.eq_ignore_ascii_case(b"GET"));
    match &*request[0].to_ascii_uppercase() {
        b"SET" if !has_get(&request[3..]) => Some("OW+update"),
        b"BITFIELD" if only_reads_fields(&request[2..]) => Some("RO+access"),
        _ => None,
    }
}

pub fn list_keys(request: &[Key]) -> Outcome<Vec<&Key>> {
    let name = request[0].to_ascii_uppercase();
    if name == b"EXEC" {
        let conditions = conditions::read(&request[1..]).unwrap_or_default();
        return Ok(conditions.iter().map(|condition| condition.key).collect());
    }
    let (kind, lengths, places) = find(&name).ok_or(UNKNOWN)?;
    let refused = check_subcommand(&kind, &name, request).err();
    if refused
        .as_ref()
        .is_some_and(|error| error.starts_with(b"-ERR unknown"))
    {
        return Err(UNKNOWN);
    }
    let is_script = matches!(kind, Scripts);
    let has_keys = match places {
        Nothing | AllShards | NotInMulti => false,
        OfSubcommand => request
            .get(1)
            .is_some_and(|word| !WITHOUT_KEY.contains(&&*word.to_ascii_uppercase())),
        _ => true,
    };
    if !has_keys || TAKE_NO_KEYS.contains(&&*name) {
        return Err(WITHOUT_KEYS);
    }
    if refused.is_some() || !lengths.contains(&request.len()) {
        return Err(WRONG_LENGTH);
    }
    let keys = find_keys(&name, request, &places);
    match keys.filter(|_| has_valid_options(&name, request, &places)) {
        Some(keys) => Ok(keys.collect()),
        None if is_script => Ok(Vec::new()),
        None => Err(WRONG_COUNT),
    }
}
