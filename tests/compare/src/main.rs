mod clusters;
mod replicas;

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{PathBuf, absolute};
use std::process::{Child, Command, ExitCode, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};
use std::{env, fs, process};

use Argument::{
    Any, BitFields, Center, Change, Conditions, CopyOptions, Count, Counted, CountedFieldPairs,
    CountedFields, CountedIds, CountedPairs, Cursor, Database, Field, FieldOptions, Fields,
    FoundOptions, GeoPlace, GetOptions, Key, Keys, Least, Limit, Most, NamePairs, NamedPlaces,
    Numbers, One, Options, Pairs, Pattern, PlaceOptions, Position, Protocol, Radius, ReadCount,
    ScanOptions, Score, ScoredFields, ScoredTexts, SetName, Several, Shape, SomeIds, SortOptions,
    Subcommand, Text, Texts, Time, Trim, UniqueTime, User, Weights, Word,
};

const SEQUENCES: u64 = 500;
const LENGTH: usize = 80;
const CONNECTIONS: usize = 3;
const READER: usize = CONNECTIONS;
const WAITER: usize = CONNECTIONS + 1;
const SUBSCRIBER: usize = CONNECTIONS + 2;
const OTHER: usize = CONNECTIONS + 3;
const WRITER: usize = CONNECTIONS + 4;
const MOVER: usize = CONNECTIONS + 5;
const TIMEOUT: Duration = Duration::from_secs(3);
const SHORTEN_TIME: Duration = Duration::from_secs(20);
const SHOWN: usize = 20;
const MOST_IN_WALK: usize = 10_000;
const FAR: u64 = 10_000_000_000;
const PING: &[u8] = b"*1\r\n$4\r\nPING\r\n";
const LEFT: [&[&str]; 4] = [
    &["CLIENT", "LIST"],
    &["PUBSUB", "NUMPAT"],
    &["PUBSUB", "CHANNELS"],
    &["PUBSUB", "SHARDCHANNELS"],
];
const EMPTY: [&[&str]; 3] = [&["FLUSHALL"], &["SCRIPT", "FLUSH"], &["FUNCTION", "FLUSH"]];
const NO_CHANNELS: &[u8] = b":0\r\n*0\r\n*0\r\n";
const LAST_PING: &[u8] = b"*2\r\n$4\r\nPING\r\n$9\r\nlast ping\r\n";
const LAST_PONGS: [&[u8]; 2] = [
    b"$9\r\nlast ping\r\n",
    b"*2\r\n$4\r\npong\r\n$9\r\nlast ping\r\n",
];

const COMMANDS: [(usize, &[u8], &[Argument]); 360] = [
    (2, b"PING", &[]),
    (1, b"PING", &[Text]),
    (6, b"GET", &[Key]),
    (8, b"SET", &[Key, Text]),
    (8, b"SET", &[Key, Text, Options]),
    (
        8,
        b"SET",
        &[
            Key,
            One(&FEW_TEXTS),
            IFNE,
            One(&FEW_TEXTS),
            Several(&OPTIONS),
        ],
    ),
    (
        24,
        b"SET",
        &[
            Key,
            One(&FEW_TEXTS),
            Any(&[b"GET"]),
            GetOptions,
            IFNE,
            One(&FEW_TEXTS),
        ],
    ),
    (6, b"SETEX", &[Key, Time, Text]),
    (8, b"EXPIRE", &[Key, Time]),
    (6, b"TTL", &[Key]),
    (8, b"DEL", &[Keys]),
    (1, b"HELLO", &[]),
    (2, b"HELLO", &[Protocol]),
    (3, b"HELLO", &[Protocol, SetName]),
    (1, b"HELLO", &[Protocol, SetName, SetName]),
    (4, b"CLIENT", &[SetName]),
    (3, b"CLIENT", &[Subcommand]),
    (2, b"ECHO", &[Text]),
    (4, b"EXISTS", &[Keys]),
    (4, b"MGET", &[Keys]),
    (6, b"INCR", &[Key]),
    (6, b"DECR", &[Key]),
    (6, b"INCRBY", &[Key, Text]),
    (6, b"DECRBY", &[Key, Text]),
    (24, b"HSET", &[Key, Pairs]),
    (8, b"HMSET", &[Key, Pairs]),
    (8, b"HSETNX", &[Key, Field, Text]),
    (6, b"HGET", &[Key, Field]),
    (6, b"HMGET", &[Key, Fields]),
    (8, b"HGETALL", &[Key]),
    (6, b"HKEYS", &[Key]),
    (6, b"HVALS", &[Key]),
    (4, b"HDEL", &[Key, Fields]),
    (4, b"HEXISTS", &[Key, Field]),
    (4, b"HLEN", &[Key]),
    (24, b"HINCRBY", &[Key, Field, Change]),
    (28, b"LPUSH", &[Key, Texts]),
    (28, b"RPUSH", &[Key, Texts]),
    (24, b"RPUSH", &[Key, Fields]),
    (3, b"LPOP", &[Key]),
    (3, b"LPOP", &[Key, Position]),
    (3, b"RPOP", &[Key]),
    (3, b"RPOP", &[Key, Position]),
    (4, b"LLEN", &[Key]),
    (24, b"LRANGE", &[Key, Position, Position]),
    (8, b"LINDEX", &[Key, Position]),
    (8, b"LTRIM", &[Key, Position, Position]),
    (28, b"SADD", &[Key, Texts]),
    (32, b"SADD", &[Key, Fields]),
    (3, b"SREM", &[Key, Texts]),
    (8, b"SREM", &[Key, Fields]),
    (16, b"SMEMBERS", &[Key]),
    (2, b"SISMEMBER", &[Key, Text]),
    (12, b"SISMEMBER", &[Key, Field]),
    (12, b"SISMEMBER", &[Key, Field, One(&[b"XX"])]),
    (2, b"SISMEMBER", &[Key, One(&[b"XX"]), Field]),
    (6, b"SCARD", &[Key]),
    (16, b"SPOP", &[Key, Count]),
    (96, b"ZADD", &[Key, ScoredFields]),
    (24, b"ZADD", &[Key, ScoredTexts]),
    (48, b"ZADD", &[Key, Any(&ADD_OPTIONS), ScoredFields]),
    (16, b"ZADD", &[Key, Any(&ADD_OPTIONS), Score, Field]),
    (8, b"ZREM", &[Key, Fields]),
    (2, b"ZREM", &[Key, Texts]),
    (12, b"ZSCORE", &[Key, Field]),
    (6, b"ZCARD", &[Key]),
    (24, b"ZINCRBY", &[Key, Score, Field]),
    (12, b"ZRANK", &[Key, Field]),
    (2, b"ZRANK", &[Key, Text]),
    (
        32,
        b"ZRANGE",
        &[Key, Position, Position, Any(&RANGE_OPTIONS)],
    ),
    (
        48,
        b"ZRANGEBYSCORE",
        &[Key, Least, Most, Any(&[b"WITHSCORES", b"XX"]), Limit],
    ),
    (8, b"MSET", &[Pairs]),
    (6, b"SETNX", &[Key, Text]),
    (6, b"GETDEL", &[Key]),
    (8, b"PEXPIRE", &[Key, Time]),
    (8, b"PTTL", &[Key]),
    (16, b"PERSIST", &[Key]),
    (6, b"TYPE", &[Key]),
    (4, b"UNLINK", &[Keys]),
    (12, b"ZREVRANGE", &[Key, Position, Position]),
    (
        12,
        b"ZREVRANGE",
        &[Key, Position, Position, Any(&RANGE_OPTIONS)],
    ),
    (16, b"ZCOUNT", &[Key, Least, Most]),
    (12, b"ZREMRANGEBYSCORE", &[Key, Least, Most]),
    (2, b"DISCARD", &[]),
    (3, b"WATCH", &[Keys]),
    (1, b"UNWATCH", &[]),
    (4, b"SELECT", &[Database]),
    (6, b"SELECT", &[USED_DATABASE]),
    (4, b"MOVE", &[Key, Database]),
    (16, b"MOVE", &[Key, USED_DATABASE]),
    (12, b"MOVE", &[HASH, USED_DATABASE]),
    (4, b"SWAPDB", &[Database, Database]),
    (8, b"SWAPDB", &[USED_DATABASE, USED_DATABASE]),
    (64, b"HSET", &[HASH, Pairs]),
    (8, b"RENAME", &[HASH, Key]),
    (8, b"RENAME", &[Key, HASH]),
    (12, b"COPY", &[HASH, Key, CopyOptions]),
    (12, b"COPY", &[Key, HASH, CopyOptions]),
    (1, b"AUTH", &[Text]),
    (2, b"AUTH", &[User, Text]),
    (24, b"SCAN", &[Cursor, ScanOptions]),
    (16, b"HSET", &[Key, NamePairs]),
    (32, b"HSCAN", &[Key, Cursor, ScanOptions]),
    (12, b"APPEND", &[Key, Text]),
    (6, b"STRLEN", &[Key]),
    (12, b"GETEX", &[Key, GetOptions]),
    (6, b"GETSET", &[Key, Text]),
    (6, b"MSETNX", &[Pairs]),
    (6, b"PSETEX", &[Key, Time, Text]),
    (16, b"INCRBYFLOAT", &[Key, One(&STEPS)]),
    (12, b"GETRANGE", &[Key, Position, Position]),
    (12, b"SETRANGE", &[Key, Position, Text]),
    (8, b"EXPIREAT", &[Key, One(&END_TIMES)]),
    (8, b"PEXPIREAT", &[Key, One(&END_TIMES)]),
    (12, b"EXPIRETIME", &[Key]),
    (12, b"PEXPIRETIME", &[Key]),
    (8, b"RENAME", &[Key, Key]),
    (8, b"RENAMENX", &[Key, Key]),
    (16, b"COPY", &[Key, Key, CopyOptions]),
    (4, b"TOUCH", &[Keys]),
    (6, b"RANDOMKEY", &[]),
    (6, b"DBSIZE", &[]),
    (12, b"KEYS", &[Pattern]),
    (4, b"KEYS", &[One(&[b"*"])]),
    (1, b"FLUSHALL", &[]),
    (1, b"FLUSHALL", &[One(&FLUSH_OPTIONS)]),
    (1, b"FLUSHDB", &[]),
    (1, b"FLUSHDB", &[One(&FLUSH_OPTIONS)]),
    (16, b"HINCRBYFLOAT", &[Key, Field, One(&STEPS)]),
    (8, b"HSTRLEN", &[Key, Field]),
    (6, b"HRANDFIELD", &[Key]),
    (12, b"HRANDFIELD", &[Key, One(&RANDOM_COUNTS)]),
    (
        12,
        b"HRANDFIELD",
        &[Key, One(&RANDOM_COUNTS), One(&[b"WITHVALUES"])],
    ),
    (12, b"LSET", &[Key, Position, Text]),
    (12, b"LREM", &[Key, Position, Field]),
    (16, b"LINSERT", &[Key, One(&PLACES), Field, Text]),
    (24, b"LPOS", &[Key, Field, PlaceOptions]),
    (8, b"LPUSHX", &[Key, Texts]),
    (8, b"RPUSHX", &[Key, Texts]),
    (16, b"LMOVE", &[Key, Key, One(&SIDES), One(&SIDES)]),
    (12, b"RPOPLPUSH", &[Key, Key]),
    (12, b"SMISMEMBER", &[Key, Fields]),
    (8, b"SRANDMEMBER", &[Key]),
    (16, b"SRANDMEMBER", &[Key, One(&RANDOM_COUNTS)]),
    (16, b"SMOVE", &[Key, Key, Field]),
    (12, b"SINTER", &[Keys]),
    (12, b"SUNION", &[Keys]),
    (12, b"SDIFF", &[Keys]),
    (8, b"SINTERSTORE", &[Key, Keys]),
    (8, b"SUNIONSTORE", &[Key, Keys]),
    (8, b"SDIFFSTORE", &[Key, Keys]),
    (24, b"SSCAN", &[Key, Cursor, ScanOptions]),
    (12, b"ZREVRANK", &[Key, Field]),
    (12, b"ZMSCORE", &[Key, Fields]),
    (6, b"ZPOPMIN", &[Key]),
    (8, b"ZPOPMIN", &[Key, Position]),
    (6, b"ZPOPMAX", &[Key]),
    (8, b"ZPOPMAX", &[Key, Position]),
    (
        24,
        b"ZREVRANGEBYSCORE",
        &[Key, Most, Least, Any(&[b"WITHSCORES", b"XX"]), Limit],
    ),
    (12, b"ZREMRANGEBYRANK", &[Key, Position, Position]),
    (32, b"ZSCAN", &[Key, Cursor, ScanOptions]),
    (24, b"EXPIRE", &[Key, UniqueTime, One(&EXPIRY_OPTIONS)]),
    (24, b"PEXPIRE", &[Key, UniqueTime, One(&EXPIRY_OPTIONS)]),
    (
        24,
        b"EXPIREAT",
        &[Key, One(&END_TIMES), One(&EXPIRY_OPTIONS)],
    ),
    (
        24,
        b"PEXPIREAT",
        &[Key, One(&END_TIMES), One(&EXPIRY_OPTIONS)],
    ),
    (4, b"EXPIRE", &[Key, UniqueTime, Any(&EXPIRY_OPTIONS)]),
    (4, b"PEXPIRE", &[Key, UniqueTime, Any(&EXPIRY_OPTIONS)]),
    (
        4,
        b"EXPIREAT",
        &[Key, One(&END_TIMES), Any(&EXPIRY_OPTIONS)],
    ),
    (
        4,
        b"PEXPIREAT",
        &[Key, One(&END_TIMES), Any(&EXPIRY_OPTIONS)],
    ),
    (16, b"SINTERCARD", &[Counted]),
    (16, b"SINTERCARD", &[Counted, One(&[b"LIMIT"]), Position]),
    (12, b"LMPOP", &[Counted, One(&SIDES)]),
    (
        12,
        b"LMPOP",
        &[Counted, One(&SIDES), One(&[b"COUNT"]), Position],
    ),
    (
        48,
        b"ZADD",
        &[SAME_SCORE, One(&[b"0"]), Field, One(&[b"0"]), Text],
    ),
    (
        24,
        b"ZRANGE",
        &[
            Key,
            Least,
            Most,
            One(&[b"BYSCORE"]),
            Any(&RANGE_OPTIONS),
            Limit,
        ],
    ),
    (
        24,
        b"ZRANGE",
        &[
            Key,
            Most,
            Least,
            One(&[b"BYSCORE"]),
            One(&[b"REV"]),
            Any(&RANGE_OPTIONS),
            Limit,
        ],
    ),
    (
        24,
        b"ZRANGE",
        &[SAME_SCORE, LEAST_NAME, MOST_NAME, One(&[b"BYLEX"]), Limit],
    ),
    (
        24,
        b"ZRANGE",
        &[
            SAME_SCORE,
            MOST_NAME,
            LEAST_NAME,
            One(&[b"BYLEX"]),
            One(&[b"REV"]),
            Limit,
        ],
    ),
    (
        4,
        b"ZRANGE",
        &[
            SAME_SCORE,
            LEAST_NAME,
            MOST_NAME,
            Any(&ALL_RANGE_OPTIONS),
            Limit,
        ],
    ),
    (
        4,
        b"ZRANGE",
        &[
            SAME_SCORE,
            Position,
            Position,
            Any(&ALL_RANGE_OPTIONS),
            Limit,
        ],
    ),
    (
        12,
        b"ZRANGE",
        &[
            OTHER_KIND,
            LEAST_NAME,
            MOST_NAME,
            One(&[b"BYLEX"]),
            Any(&[b"XX"]),
            Limit,
        ],
    ),
    (2, b"ZRANGE", &[Key, One(&[b"XX"]), Position, Position]),
    (
        12,
        b"ZRANGESTORE",
        &[Key, Key, Position, Position, Any(&[b"REV"])],
    ),
    (
        12,
        b"ZRANGESTORE",
        &[Key, Key, Least, Most, One(&[b"BYSCORE"]), Limit],
    ),
    (
        12,
        b"ZRANGESTORE",
        &[
            Key,
            Key,
            Most,
            Least,
            One(&[b"BYSCORE"]),
            One(&[b"REV"]),
            Limit,
        ],
    ),
    (
        12,
        b"ZRANGESTORE",
        &[
            Key,
            SAME_SCORE,
            LEAST_NAME,
            MOST_NAME,
            One(&[b"BYLEX"]),
            Limit,
        ],
    ),
    (
        12,
        b"ZRANGESTORE",
        &[
            Key,
            SAME_SCORE,
            MOST_NAME,
            LEAST_NAME,
            One(&[b"BYLEX"]),
            One(&[b"REV"]),
            Limit,
        ],
    ),
    (
        4,
        b"ZRANGESTORE",
        &[
            Key,
            SAME_SCORE,
            Position,
            Position,
            Any(&ALL_RANGE_OPTIONS),
            Limit,
        ],
    ),
    (
        24,
        b"ZRANGEBYLEX",
        &[SAME_SCORE, LEAST_NAME, MOST_NAME, Any(&[b"XX"]), Limit],
    ),
    (
        12,
        b"ZRANGEBYLEX",
        &[OTHER_KIND, LEAST_NAME, MOST_NAME, Any(&[b"XX"]), Limit],
    ),
    (
        24,
        b"ZREVRANGEBYLEX",
        &[SAME_SCORE, MOST_NAME, LEAST_NAME, Any(&[b"XX"]), Limit],
    ),
    (
        12,
        b"ZREVRANGEBYLEX",
        &[OTHER_KIND, MOST_NAME, LEAST_NAME, Any(&[b"XX"]), Limit],
    ),
    (
        2,
        b"ZRANGEBYLEX",
        &[SAME_SCORE, LEAST_NAME, MOST_NAME, Any(&RANGE_OPTIONS)],
    ),
    (
        2,
        b"ZREVRANGEBYLEX",
        &[SAME_SCORE, MOST_NAME, LEAST_NAME, Any(&RANGE_OPTIONS)],
    ),
    (16, b"ZLEXCOUNT", &[SAME_SCORE, LEAST_NAME, MOST_NAME]),
    (12, b"ZREMRANGEBYLEX", &[SAME_SCORE, LEAST_NAME, MOST_NAME]),
    (12, b"ZRANK", &[Key, Field, One(&[b"WITHSCORE"])]),
    (12, b"ZREVRANK", &[Key, Field, One(&[b"WITHSCORE"])]),
    (24, b"ZUNION", &[Counted, Weights, Any(&[b"WITHSCORES"])]),
    (24, b"ZINTER", &[Counted, Weights, Any(&[b"WITHSCORES"])]),
    (16, b"ZDIFF", &[Counted, Any(&[b"WITHSCORES"])]),
    (2, b"ZDIFF", &[Counted, Weights]),
    (16, b"ZUNIONSTORE", &[Key, Counted, Weights]),
    (16, b"ZINTERSTORE", &[Key, Counted, Weights]),
    (12, b"ZDIFFSTORE", &[Key, Counted]),
    (
        2,
        b"ZUNIONSTORE",
        &[Key, Counted, Weights, Any(&[b"WITHSCORES"])],
    ),
    (2, b"ZDIFFSTORE", &[Key, Counted, Weights]),
    (12, b"ZINTERCARD", &[Counted]),
    (12, b"ZINTERCARD", &[Counted, One(&[b"LIMIT"]), Position]),
    (12, b"ZMPOP", &[Counted, One(&ENDS)]),
    (
        12,
        b"ZMPOP",
        &[Counted, One(&ENDS), One(&[b"COUNT"]), Position],
    ),
    (8, b"ZRANDMEMBER", &[Key]),
    (16, b"ZRANDMEMBER", &[Key, One(&RANDOM_COUNTS)]),
    (
        16,
        b"ZRANDMEMBER",
        &[Key, One(&RANDOM_COUNTS), One(&[b"WITHSCORES"])],
    ),
    (4, b"ZREM", &[SAME_SCORE, Fields]),
    (
        4,
        b"ZRANGESTORE",
        &[
            SAME_SCORE,
            SAME_SCORE,
            LEAST_NAME,
            MOST_NAME,
            One(&[b"BYLEX"]),
        ],
    ),
    (2, b"SET", &[SAME_SCORE, Text]),
    (6, b"DEL", &[SAME_SCORE]),
    (12, b"SET", &[One(&NUMBERS), One(&STEPS)]),
    (12, b"SET", &[One(&WORD_KEYS), Word]),
    (16, b"HSET", &[One(&HASH_KEYS), Field, One(&STEPS)]),
    (16, b"RPUSH", &[LIST, Numbers]),
    (16, b"SADD", &[SET, Numbers]),
    (4, b"DEL", &[One(&[LIST_KEY, SET_KEY])]),
    (16, b"SORT", &[LIST, SortOptions]),
    (16, b"SORT", &[SET, SortOptions]),
    (16, b"SORT", &[Key, SortOptions]),
    (16, b"SORT", &[Key, One(&[b"ALPHA"]), SortOptions]),
    (8, b"SORT_RO", &[LIST, SortOptions]),
    (8, b"SORT_RO", &[SET, SortOptions]),
    (8, b"SORT_RO", &[Key, One(&[b"ALPHA"]), SortOptions]),
    (16, b"DELEX", &[Key, One(&EQUAL_OPTIONS), Text]),
    (
        8,
        b"DELEX",
        &[One(&NUMBERS), One(&EQUAL_OPTIONS), One(&STEPS)],
    ),
    (16, b"INCREX", &[Key, Several(&STEP_OPTIONS)]),
    (24, b"INCREX", &[One(&NUMBERS), Several(&STEP_OPTIONS)]),
    (24, b"MSETEX", &[CountedPairs, Several(&PAIR_OPTIONS)]),
    (
        24,
        b"LCS",
        &[One(&WORD_KEYS), One(&WORD_KEYS), Several(&LCS_OPTIONS)],
    ),
    (8, b"LCS", &[Key, Key, Several(&LCS_OPTIONS)]),
    (24, b"HGETDEL", &[Key, One(&FIELDS_WORDS), CountedFields]),
    (
        24,
        b"HEXPIRE",
        &[Key, Time, One(&FIELDS_WORDS), CountedFields],
    ),
    (
        24,
        b"HEXPIRE",
        &[
            Key,
            UniqueTime,
            One(&EXPIRY_OPTIONS),
            One(&FIELDS_WORDS),
            CountedFields,
        ],
    ),
    (
        4,
        b"HEXPIRE",
        &[
            Key,
            UniqueTime,
            Any(&EXPIRY_OPTIONS),
            One(&FIELDS_WORDS),
            CountedFields,
        ],
    ),
    (
        24,
        b"HPEXPIRE",
        &[Key, Time, One(&FIELDS_WORDS), CountedFields],
    ),
    (
        24,
        b"HPEXPIRE",
        &[
            Key,
            UniqueTime,
            One(&EXPIRY_OPTIONS),
            One(&FIELDS_WORDS),
            CountedFields,
        ],
    ),
    (
        4,
        b"HPEXPIRE",
        &[
            Key,
            UniqueTime,
            Any(&EXPIRY_OPTIONS),
            One(&FIELDS_WORDS),
            CountedFields,
        ],
    ),
    (
        24,
        b"HEXPIREAT",
        &[Key, One(&END_TIMES), One(&FIELDS_WORDS), CountedFields],
    ),
    (
        24,
        b"HEXPIREAT",
        &[
            Key,
            One(&END_TIMES),
            One(&EXPIRY_OPTIONS),
            One(&FIELDS_WORDS),
            CountedFields,
        ],
    ),
    (
        4,
        b"HEXPIREAT",
        &[
            Key,
            One(&END_TIMES),
            Any(&EXPIRY_OPTIONS),
            One(&FIELDS_WORDS),
            CountedFields,
        ],
    ),
    (
        24,
        b"HPEXPIREAT",
        &[Key, One(&END_TIMES), One(&FIELDS_WORDS), CountedFields],
    ),
    (
        24,
        b"HPEXPIREAT",
        &[
            Key,
            One(&END_TIMES),
            One(&EXPIRY_OPTIONS),
            One(&FIELDS_WORDS),
            CountedFields,
        ],
    ),
    (
        4,
        b"HPEXPIREAT",
        &[
            Key,
            One(&END_TIMES),
            Any(&EXPIRY_OPTIONS),
            One(&FIELDS_WORDS),
            CountedFields,
        ],
    ),
    (
        24,
        b"HGETEX",
        &[Key, GetOptions, One(&FIELDS_WORDS), CountedFields],
    ),
    (
        4,
        b"HGETEX",
        &[
            Key,
            Several(&FIELD_OPTIONS),
            One(&FIELDS_WORDS),
            CountedFields,
        ],
    ),
    (
        48,
        b"HSETEX",
        &[Key, FieldOptions, One(&FIELDS_WORDS), CountedFieldPairs],
    ),
    (
        4,
        b"HSETEX",
        &[
            Key,
            Several(&FIELD_OPTIONS),
            One(&FIELDS_WORDS),
            CountedFieldPairs,
        ],
    ),
    (12, b"HTTL", &[Key, One(&FIELDS_WORDS), CountedFields]),
    (12, b"HPTTL", &[Key, One(&FIELDS_WORDS), CountedFields]),
    (
        12,
        b"HEXPIRETIME",
        &[Key, One(&FIELDS_WORDS), CountedFields],
    ),
    (
        12,
        b"HPEXPIRETIME",
        &[Key, One(&FIELDS_WORDS), CountedFields],
    ),
    (12, b"HPERSIST", &[Key, One(&FIELDS_WORDS), CountedFields]),
    (2, b"RESET", &[]),
    (6, b"CLIENT", &[One(&[b"GETNAME"])]),
    (
        6,
        b"CLIENT",
        &[One(&[b"SETINFO"]), One(&INFO_NAMES), One(&NAMES)],
    ),
    (
        6,
        b"CLIENT",
        &[One(&[b"NO-EVICT", b"NO-TOUCH"]), One(&SWITCHES)],
    ),
    (6, b"OBJECT", &[One(&[b"REFCOUNT"]), Key]),
    (6, b"OBJECT", &[One(&[b"IDLETIME", b"FREQ"]), Key]),
    (2, b"OBJECT", &[Subcommand]),
    (2, b"TIME", &[]),
    (2, b"LASTSAVE", &[]),
    (2, b"ACL", &[One(&[b"WHOAMI"])]),
    (2, b"ACL", &[Subcommand]),
    (6, b"MEMORY", &[One(&[b"USAGE"]), Key]),
    (
        6,
        b"MEMORY",
        &[One(&[b"USAGE"]), Key, One(&[b"SAMPLES"]), Position],
    ),
    (2, b"MEMORY", &[Subcommand]),
    (1, b"INFO", &[]),
    (1, b"INFO", &[Text]),
    (1, b"QUIT", &[]),
    (1, b"MULTI", &[]),
    (2, b"EXEC", &[]),
    (2, b"EXEC", &[Conditions]),
    (24, b"SETBIT", &[Key, One(&BIT_PLACES), One(&BITS)]),
    (12, b"GETBIT", &[Key, One(&BIT_PLACES)]),
    (6, b"BITCOUNT", &[Key]),
    (
        16,
        b"BITCOUNT",
        &[Key, Position, Position, Any(&[b"BYTE", b"BIT"])],
    ),
    (6, b"BITPOS", &[Key, One(&BITS)]),
    (6, b"BITPOS", &[Key, One(&BITS), Position]),
    (
        16,
        b"BITPOS",
        &[Key, One(&BITS), Position, Position, Any(&[b"BYTE", b"BIT"])],
    ),
    (24, b"BITOP", &[One(&BIT_OPERATIONS), Key, Keys]),
    (6, b"BITOP", &[One(&[b"NOT"]), Key, Key]),
    (48, b"BITFIELD", &[Key, BitFields]),
    (16, b"BITFIELD_RO", &[Key, BitFields]),
    (
        12,
        b"BITFIELD_RO",
        &[Key, One(&[b"GET"]), One(&BIT_KINDS), One(&BIT_PLACES)],
    ),
    (12, b"SUBSTR", &[Key, Position, Position]),
    (24, b"DELIFEQ", &[Key, Text]),
    (6, b"BLPOP", &[Keys, One(&TIMEOUTS)]),
    (6, b"BRPOP", &[Keys, One(&TIMEOUTS)]),
    (
        6,
        b"BLMOVE",
        &[Key, Key, One(&SIDES), One(&SIDES), One(&TIMEOUTS)],
    ),
    (6, b"BRPOPLPUSH", &[Key, Key, One(&TIMEOUTS)]),
    (4, b"BLMPOP", &[One(&TIMEOUTS), Counted, One(&SIDES)]),
    (
        4,
        b"BLMPOP",
        &[
            One(&TIMEOUTS),
            Counted,
            One(&SIDES),
            One(&[b"COUNT"]),
            Position,
        ],
    ),
    (6, b"BZPOPMIN", &[Keys, One(&TIMEOUTS)]),
    (6, b"BZPOPMAX", &[Keys, One(&TIMEOUTS)]),
    (4, b"BZMPOP", &[One(&TIMEOUTS), Counted, One(&ENDS)]),
    (
        4,
        b"BZMPOP",
        &[
            One(&TIMEOUTS),
            Counted,
            One(&ENDS),
            One(&[b"COUNT"]),
            Position,
        ],
    ),
    (64, b"PUBLISH", &[One(&CHANNELS), Text]),
    (24, b"SPUBLISH", &[One(&CHANNELS), Text]),
    (12, b"PUBSUB", &[One(&[b"NUMSUB"]), Fields]),
    (6, b"PUBSUB", &[One(&[b"SHARDNUMSUB"]), Fields]),
    (
        6,
        b"PUBSUB",
        &[One(&[b"CHANNELS", b"SHARDCHANNELS"]), Pattern],
    ),
    (4, b"PUBSUB", &[One(&[b"NUMPAT"])]),
    (1, b"PUBSUB", &[Subcommand]),
    (16, b"PFADD", &[UNIQUE, Texts]),
    (12, b"PFADD", &[UNIQUE, Fields]),
    (2, b"PFADD", &[UNIQUE]),
    (12, b"PFCOUNT", &[UNIQUE]),
    (8, b"PFCOUNT", &[UNIQUE, UNIQUE]),
    (4, b"PFCOUNT", &[Keys]),
    (8, b"PFMERGE", &[UNIQUE, UNIQUE, UNIQUE]),
    (2, b"PFMERGE", &[UNIQUE]),
    (3, b"PFMERGE", &[UNIQUE, Keys]),
    (2, b"SET", &[UNIQUE, Text]),
    (1, b"RPUSH", &[UNIQUE, Texts]),
    (4, b"DEL", &[UNIQUE]),
    (2, b"TYPE", &[UNIQUE]),
    (64, b"GEOADD", &[GEO, NamedPlaces]),
    (16, b"GEOADD", &[GEO, Any(&GEO_ADD_OPTIONS), NamedPlaces]),
    (4, b"GEOADD", &[Key, NamedPlaces]),
    (12, b"GEOPOS", &[GEO, Fields]),
    (12, b"GEOHASH", &[GEO, Fields]),
    (12, b"GEODIST", &[GEO, Field, Field]),
    (12, b"GEODIST", &[GEO, Field, Field, One(&UNITS)]),
    (4, b"GEOPOS", &[OTHER_KIND, Fields]),
    (4, b"GEOHASH", &[OTHER_KIND, Fields]),
    (4, b"GEODIST", &[OTHER_KIND, Field, Field]),
    (64, b"GEOSEARCH", &[GEO, Center, Shape, FoundOptions]),
    (4, b"GEOSEARCH", &[OTHER_KIND, Center, Shape, FoundOptions]),
    (
        24,
        b"GEOSEARCHSTORE",
        &[GEO, INLAND, Center, Shape, FoundOptions],
    ),
    (
        12,
        b"GEOSEARCHSTORE",
        &[
            Key,
            INLAND,
            Center,
            Shape,
            FoundOptions,
            One(&[b"STOREDIST"]),
        ],
    ),
    (24, b"GEORADIUS", &[GEO, GeoPlace, Radius, FoundOptions]),
    (16, b"GEORADIUS_RO", &[GEO, GeoPlace, Radius, FoundOptions]),
    (
        24,
        b"GEORADIUSBYMEMBER",
        &[GEO, Field, Radius, FoundOptions],
    ),
    (
        16,
        b"GEORADIUSBYMEMBER_RO",
        &[GEO, Field, Radius, FoundOptions],
    ),
    (
        8,
        b"GEORADIUS",
        &[
            INLAND,
            GeoPlace,
            Radius,
            FoundOptions,
            One(&[b"STORE"]),
            GEO,
        ],
    ),
    (
        8,
        b"GEORADIUS",
        &[
            INLAND,
            GeoPlace,
            Radius,
            FoundOptions,
            One(&[b"STOREDIST"]),
            Key,
        ],
    ),
    (
        8,
        b"GEORADIUSBYMEMBER",
        &[INLAND, Field, Radius, FoundOptions, One(&[b"STORE"]), GEO],
    ),
    (
        8,
        b"GEORADIUSBYMEMBER",
        &[
            INLAND,
            Field,
            Radius,
            FoundOptions,
            One(&[b"STOREDIST"]),
            Key,
        ],
    ),
    (
        2,
        b"GEORADIUS_RO",
        &[INLAND, GeoPlace, Radius, One(&[b"STORE"]), GEO],
    ),
    (
        2,
        b"GEORADIUSBYMEMBER_RO",
        &[INLAND, Field, Radius, One(&[b"STORE"]), GEO],
    ),
    (
        12,
        b"ZRANGE",
        &[GEO, Position, Position, Any(&RANGE_OPTIONS)],
    ),
    (12, b"ZSCORE", &[GEO, Field]),
    (8, b"ZREM", &[GEO, Field]),
    (4, b"ZCARD", &[GEO]),
    (8, b"ZUNIONSTORE", &[Key, One(&[b"2"]), GEO, Key]),
    (4, b"DEL", &[GEO]),
    (2, b"SET", &[GEO, Text]),
    (1, b"UNKNOWN", &[Keys]),
    (1, b"GETS", &[Key, Text]),
    (1, b"", &[Text]),
    (1, b"line\r\nbreak", &[Text, Text]),
    (1, b"\xff\0x", &[Text]),
];

const WAITING_COMMANDS: [(usize, &[u8], &[Argument]); 9] = [
    (3, b"BLPOP", &[Keys, One(&LONG_TIMEOUTS)]),
    (3, b"BRPOP", &[Keys, One(&LONG_TIMEOUTS)]),
    (
        3,
        b"BLMOVE",
        &[
            Key,
            Key,
            One(&[b"LEFT", b"RIGHT"]),
            One(&[b"LEFT", b"RIGHT"]),
            One(&LONG_TIMEOUTS),
        ],
    ),
    (3, b"BRPOPLPUSH", &[Key, Key, One(&LONG_TIMEOUTS)]),
    (
        2,
        b"BLMPOP",
        &[
            One(&LONG_TIMEOUTS),
            One(&[b"1"]),
            Key,
            One(&[b"LEFT", b"RIGHT"]),
        ],
    ),
    (
        2,
        b"BLMPOP",
        &[
            One(&LONG_TIMEOUTS),
            One(&[b"2"]),
            Key,
            Key,
            One(&[b"LEFT", b"RIGHT"]),
            One(&[b"COUNT"]),
            One(&[b"1", b"2", b"100"]),
        ],
    ),
    (3, b"BZPOPMIN", &[Keys, One(&LONG_TIMEOUTS)]),
    (3, b"BZPOPMAX", &[Keys, One(&LONG_TIMEOUTS)]),
    (
        3,
        b"BZMPOP",
        &[
            One(&LONG_TIMEOUTS),
            One(&[b"2"]),
            Key,
            Key,
            One(&[b"MIN", b"MAX"]),
            One(&[b"COUNT"]),
            One(&[b"1", b"2", b"100"]),
        ],
    ),
];

const WAKING_COMMANDS: [(usize, &[u8], &[Argument]); 20] = [
    (8, b"LPUSH", &[Key, Texts]),
    (8, b"RPUSH", &[Key, Texts]),
    (16, b"ZADD", &[Key, ScoredFields]),
    (4, b"ZINCRBY", &[Key, Score, Field]),
    (4, b"DEL", &[Keys]),
    (4, b"RENAME", &[Key, Key]),
    (2, b"RENAMENX", &[Key, Key]),
    (4, b"COPY", &[Key, Key, CopyOptions]),
    (4, b"LMOVE", &[Key, Key, One(&SIDES), One(&SIDES)]),
    (2, b"RPOPLPUSH", &[Key, Key]),
    (2, b"LPOP", &[Key]),
    (2, b"ZPOPMIN", &[Key]),
    (4, b"SORT", &[LIST, One(&[b"ALPHA"]), One(&[b"STORE"]), Key]),
    (4, b"ZUNIONSTORE", &[Key, Counted, Weights]),
    (4, b"ZRANGESTORE", &[Key, Key, Position, Position]),
    (2, b"SET", &[Key, Text]),
    (2, b"RPUSH", &[LIST, Numbers]),
    (2, b"SWAPDB", &[USED_DATABASE, USED_DATABASE]),
    (2, b"MOVE", &[Key, USED_DATABASE]),
    (1, b"FLUSHALL", &[]),
];

const WAITING_STREAM_COMMANDS: &[(usize, &[u8], &[Argument])] = &[
    (
        2,
        b"XREAD",
        &[
            ReadCount,
            One(&[b"BLOCK"]),
            One(&[b"0"]),
            One(&[b"STREAMS"]),
            STREAM,
            One(&[b"$", b"$", b"3"]),
        ],
    ),
    (
        1,
        b"XREAD",
        &[
            One(&[b"BLOCK"]),
            One(&[b"0"]),
            One(&[b"STREAMS"]),
            STREAM,
            Key,
            One(&[b"$"]),
            One(&[b"$"]),
        ],
    ),
    (
        3,
        b"XREADGROUP",
        &[
            One(&[b"GROUP"]),
            One(&[b"1"]),
            GROUP,
            ReadCount,
            One(&[b"BLOCK"]),
            One(&[b"0"]),
            Any(&[b"NOACK"]),
            One(&[b"STREAMS"]),
            STREAM,
            One(&[b">"]),
        ],
    ),
];

const WAKING_STREAM_COMMANDS: &[(usize, &[u8], &[Argument])] = &[
    (12, b"XADD", &[STREAM, One(&NEW_IDS), Pairs]),
    (2, b"XADD", &[STREAM, Trim, One(&NEW_IDS), Pairs]),
    (2, b"XDEL", &[STREAM, SomeIds]),
    (2, b"XTRIM", &[STREAM, Trim]),
    (2, b"XGROUP", &[One(&[b"DESTROY"]), STREAM, GROUP]),
    (2, b"XGROUP", &[One(&[b"SETID"]), STREAM, GROUP, LAST_ID]),
    (1, b"XSETID", &[STREAM, One(&START_IDS)]),
    (2, b"DEL", &[STREAM]),
    (1, b"RENAME", &[STREAM, Key]),
    (1, b"RENAME", &[Key, STREAM]),
    (1, b"SET", &[STREAM, Text]),
    (1, b"SWAPDB", &[USED_DATABASE, USED_DATABASE]),
    (1, b"FLUSHALL", &[]),
];

// "dump" stands for the last value that the same server dumped, "broken" for one with a wrong end.
// The other server cannot read it before #336.
const DUMP_COMMANDS: &[(usize, &[u8], &[Argument])] = &[
    (12, b"DUMP", &[Key]),
    (24, b"DUMP", &[One(&DUMPED_KEYS)]),
    (4, b"DUMP", &[SAME_SCORE]),
];
const DUMPED_COMMANDS: &[(usize, &[u8], &[Argument])] = &[
    (2, b"SET", &[Key, Text]),
    (2, b"RPUSH", &[Key, Texts]),
    (2, b"SADD", &[Key, Texts]),
    (2, b"ZADD", &[Key, ScoredFields]),
    (2, b"HSET", &[Key, Pairs]),
    (2, b"HINCRBY", &[HASH, Field, Change]),
    (4, b"XADD", &[STREAM, One(&NEW_IDS), Pairs]),
    (
        4,
        b"PHSET",
        &[
            PATHS,
            One(&PATH_NAMES),
            One(&[b"FIELDS"]),
            CountedFieldPairs,
        ],
    ),
];
const RESTORE_COMMANDS: &[(usize, &[u8], &[Argument])] = &[
    (12, b"RESTORE", &[Key, One(&RESTORE_TIMES), DUMP]),
    (
        24,
        b"RESTORE",
        &[Key, One(&RESTORE_TIMES), DUMP, One(&[b"REPLACE"])],
    ),
    (
        12,
        b"RESTORE",
        &[
            One(&RESTORED_KEYS),
            One(&RESTORE_TIMES),
            DUMP,
            One(&[b"REPLACE"]),
        ],
    ),
    (
        12,
        b"RESTORE",
        &[
            Key,
            One(&END_TIMES),
            DUMP,
            One(&[b"ABSTTL"]),
            Any(&[b"REPLACE"]),
        ],
    ),
    (
        4,
        b"RESTORE",
        &[
            Key,
            One(&RESTORE_TIMES),
            DUMP,
            One(&[b"REPLACE", b"text"]),
            One(&[b"IDLETIME", b"FREQ"]),
            One(&NUMBERS),
        ],
    ),
    (
        4,
        b"RESTORE",
        &[
            Key,
            One(&RESTORE_TIMES),
            One(&[b"broken"]),
            One(&[b"REPLACE"]),
        ],
    ),
];

// No command here answers with a number that the server chooses.
const STREAM_COMMANDS: &[(usize, &[u8], &[Argument])] = &[
    (24, b"XADD", &[STREAM, One(&NEW_IDS), Pairs]),
    (
        4,
        b"XADD",
        &[STREAM, One(&[b"NOMKSTREAM"]), One(&NEW_IDS), Pairs],
    ),
    (6, b"XADD", &[STREAM, Trim, One(&NEW_IDS), Pairs]),
    (2, b"XADD", &[Key, One(&NEW_IDS), Pairs]),
    (3, b"XLEN", &[STREAM]),
    (6, b"XRANGE", &[STREAM, One(&IDS), One(&IDS)]),
    (
        4,
        b"XRANGE",
        &[STREAM, One(&[b"-"]), One(&[b"+"]), ReadCount],
    ),
    (4, b"XREVRANGE", &[STREAM, One(&IDS), One(&IDS), ReadCount]),
    (8, b"XDEL", &[STREAM, SomeIds]),
    (4, b"XDELEX", &[STREAM, One(&REFERENCES), CountedIds]),
    (4, b"XDELEX", &[STREAM, CountedIds]),
    (6, b"XTRIM", &[STREAM, Trim]),
    (4, b"XSETID", &[STREAM, One(&START_IDS)]),
    (
        6,
        b"XREAD",
        &[ReadCount, One(&[b"STREAMS"]), STREAM, One(&IDS)],
    ),
    (
        4,
        b"XREAD",
        &[
            ReadCount,
            One(&[b"BLOCK"]),
            One(&BLOCK_TIMES),
            One(&[b"STREAMS"]),
            STREAM,
            One(&IDS),
        ],
    ),
    (
        4,
        b"XREADGROUP",
        &[
            One(&[b"GROUP"]),
            GROUP,
            GROUP,
            One(&[b"BLOCK"]),
            One(&BLOCK_TIMES),
            One(&[b"STREAMS"]),
            STREAM,
            One(&[b">", b">", b"0"]),
        ],
    ),
    (
        6,
        b"XPENDING",
        &[
            STREAM,
            GROUP,
            One(&IDS),
            One(&[b"+", b"+", b"2"]),
            One(&NUMBERS),
        ],
    ),
    (
        6,
        b"XPENDING",
        &[
            STREAM,
            GROUP,
            One(&[b"IDLE"]),
            One(&IDLE_TIMES),
            One(&[b"-"]),
            One(&[b"+"]),
            One(&[b"10"]),
            GROUP,
        ],
    ),
    (6, b"XINFO", &[One(&[b"CONSUMERS"]), STREAM, GROUP]),
    (4, b"XINFO", &[One(&[b"STREAM"]), STREAM]),
    (
        4,
        b"XINFO",
        &[One(&[b"STREAM"]), STREAM, One(&[b"FULL"]), ReadCount],
    ),
    (
        8,
        b"XGROUP",
        &[One(&[b"CREATE"]), STREAM, GROUP, One(&START_IDS)],
    ),
    (
        4,
        b"XGROUP",
        &[
            One(&[b"CREATE"]),
            STREAM,
            GROUP,
            One(&START_IDS),
            One(&[b"MKSTREAM"]),
            One(&[b"ENTRIESREAD"]),
            One(&NUMBERS),
        ],
    ),
    (4, b"XGROUP", &[One(&[b"SETID"]), STREAM, GROUP, LAST_ID]),
    (2, b"XGROUP", &[One(&[b"DESTROY"]), STREAM, GROUP]),
    (
        6,
        b"XGROUP",
        &[
            One(&[b"CREATECONSUMER", b"DELCONSUMER"]),
            STREAM,
            GROUP,
            GROUP,
        ],
    ),
    (
        24,
        b"XREADGROUP",
        &[
            One(&[b"GROUP"]),
            GROUP,
            GROUP,
            ReadCount,
            Any(&[b"NOACK"]),
            One(&[b"STREAMS"]),
            STREAM,
            One(&[b">", b">", b">", b"0", b"1", b"2-1", b"text"]),
        ],
    ),
    (12, b"XACK", &[STREAM, GROUP, SomeIds]),
    (
        4,
        b"XACKDEL",
        &[STREAM, GROUP, One(&REFERENCES), CountedIds],
    ),
    (4, b"XACKDEL", &[STREAM, GROUP, CountedIds]),
    (8, b"XPENDING", &[STREAM, GROUP]),
    (8, b"XINFO", &[One(&[b"GROUPS"]), STREAM]),
    (
        8,
        b"XCLAIM",
        &[STREAM, GROUP, GROUP, One(&IDLE_TIMES), SomeIds],
    ),
    (
        6,
        b"XCLAIM",
        &[
            STREAM,
            GROUP,
            GROUP,
            One(&IDLE_TIMES),
            SomeIds,
            Any(&[b"FORCE", b"JUSTID"]),
        ],
    ),
    (
        6,
        b"XAUTOCLAIM",
        &[
            STREAM,
            GROUP,
            GROUP,
            One(&IDLE_TIMES),
            One(&IDS),
            ReadCount,
            Any(&[b"JUSTID"]),
        ],
    ),
    (1, b"DEL", &[STREAM]),
    (2, b"TYPE", &[STREAM]),
    (2, b"COPY", &[STREAM, Key, CopyOptions]),
    (2, b"RENAME", &[STREAM, STREAM]),
];

const PATH_COMMANDS: &[(usize, &[u8], &[Argument])] = &[
    (
        24,
        b"PHSET",
        &[
            PATHS,
            One(&PATH_NAMES),
            One(&[b"FIELDS"]),
            CountedFieldPairs,
        ],
    ),
    (
        6,
        b"PHSET",
        &[
            PATHS,
            One(&PATH_NAMES),
            One(&FIELD_CONDITIONS),
            One(&[b"FIELDS"]),
            CountedFieldPairs,
        ],
    ),
    (
        6,
        b"PHMSET",
        &[
            PATHS,
            One(&PATH_NAMES),
            One(&[b"FIELDS"]),
            CountedFieldPairs,
            One(&PATH_NAMES),
            One(&[b"FIELDS"]),
            CountedFieldPairs,
        ],
    ),
    (8, b"PHGET", &[PATHS, One(&PATH_NAMES), Fields]),
    (
        6,
        b"PHMGET",
        &[PATHS, One(&PATH_NAMES), One(&[b"FIELDS"]), CountedFields],
    ),
    (8, b"PHGETALL", &[PATHS, One(&PATH_NAMES)]),
    (8, b"PHDEL", &[PATHS, One(&PATH_NAMES), Fields]),
    (4, b"PHPATHCOUNT", &[PATHS]),
    (
        4,
        b"PHPATHCOUNT",
        &[PATHS, One(&[b"PREFIX"]), One(&PATH_NAMES)],
    ),
    (4, b"PHPATHEXISTS", &[PATHS, One(&PATH_NAMES)]),
    (
        4,
        b"PHPATHDEL",
        &[PATHS, One(&PATH_NAMES), Any(&[b"WITHSUBPATHS"])],
    ),
    (
        8,
        b"PHPREFIXES",
        &[PATHS, One(&PATH_NAMES), Any(&[b"EXCLUDESELF", b"LENGTHS"])],
    ),
    (
        6,
        b"PHPREFIXES",
        &[
            PATHS,
            One(&PATH_NAMES),
            Any(&[b"EXCLUDESELF", b"LENGTHS"]),
            One(&[b"WITHVALUES"]),
        ],
    ),
    (
        4,
        b"PHPREFIXES",
        &[
            PATHS,
            One(&PATH_NAMES),
            One(&[b"COUNT", b"MAXPATHLEN"]),
            One(&NUMBERS),
            One(&[b"FIELDS"]),
            CountedFields,
        ],
    ),
    (
        12,
        b"PHSCAN",
        &[PATHS, One(&PATH_NAMES), Cursor, ScanOptions],
    ),
    (8, b"PHPATHSCAN", &[PATHS, Cursor, ScanOptions]),
    (
        8,
        b"PHPATHSCAN",
        &[
            PATHS,
            Cursor,
            One(&[b"PREFIX"]),
            One(&PATH_NAMES),
            ScanOptions,
        ],
    ),
    (2, b"PHSCAN", &[Key, One(&PATH_NAMES), Cursor, ScanOptions]),
    (2, b"PHPATHSCAN", &[Key, Cursor, ScanOptions]),
    (2, b"HGETALL", &[PATHS]),
    (2, b"TYPE", &[PATHS]),
    (2, b"COPY", &[PATHS, Key, CopyOptions]),
    (1, b"DEL", &[PATHS]),
    (1, b"PHGETALL", &[Key, One(&PATH_NAMES)]),
];

const SUBSCRIBER_COMMANDS: [(usize, &[u8], &[Argument]); 16] = [
    (8, b"SUBSCRIBE", &[Fields]),
    (8, b"PSUBSCRIBE", &[Pattern]),
    (4, b"PSUBSCRIBE", &[Pattern, Pattern, One(&[b"*"])]),
    (4, b"UNSUBSCRIBE", &[Fields]),
    (2, b"UNSUBSCRIBE", &[]),
    (4, b"PUNSUBSCRIBE", &[Pattern, One(&[b"*"])]),
    (2, b"PUNSUBSCRIBE", &[]),
    (4, b"PUBLISH", &[One(&CHANNELS), Text]),
    (8, b"SSUBSCRIBE", &[Fields]),
    (4, b"SUNSUBSCRIBE", &[Fields]),
    (2, b"SUNSUBSCRIBE", &[]),
    (2, b"SPUBLISH", &[One(&CHANNELS), Text]),
    (2, b"PING", &[Text]),
    (2, b"HELLO", &[One(&[b"2", b"3"])]),
    (2, b"GET", &[Key]),
    (1, b"RESET", &[]),
];

const KNOWN_DIFFERENCES: [KnownDifference; 84] = [
    KnownDifference {
        command: "EXEC",
        reason: "hotkeep looks at the slot before the conditions, this is not repaired yet",
        is_expected: |_, valkey, hotkeep| {
            let refused: [&[u8]; 3] = [b"-CLUSTERDOWN", b"-MOVED ", b"-ASK "];
            [&b"*-1\r\n"[..], b"_\r\n"].contains(&valkey)
                && refused.iter().any(|start| hotkeep.starts_with(start))
        },
    },
    KnownDifference {
        command: "DUMP",
        reason: "each server has its own form, it must restore the same value",
        is_expected: |_, valkey, hotkeep| {
            read_dump(valkey).is_some() && read_dump(hotkeep).is_some()
        },
    },
    KnownDifference {
        command: "PUBSUB",
        reason: "the order of the channels is not fixed, everything else must be the same",
        is_expected: |words, valkey, hotkeep| {
            (has_word(words, b"CHANNELS") || has_word(words, b"SHARDCHANNELS"))
                && is_same_sorted(valkey, hotkeep, 1)
        },
    },
    KnownDifference {
        command: "TIME",
        reason: "the clock goes on between the two servers, a second is accepted",
        is_expected: |_, valkey, hotkeep| {
            let [valkey, hotkeep] = [valkey, hotkeep].map(|reply| {
                let seconds = split_replies(reply, 2)?.swap_remove(0);
                str::from_utf8(split_lines(&seconds).get(1)?)
                    .ok()?
                    .trim_end()
                    .parse::<u64>()
                    .ok()
            });
            valkey
                .zip(hotkeep)
                .is_some_and(|(valkey, hotkeep)| valkey.abs_diff(hotkeep) <= 1)
        },
    },
    KnownDifference {
        command: "OBJECT",
        reason: "the clock goes on between the two servers, a second is accepted",
        is_expected: |words, valkey, hotkeep| {
            has_word(words, b"IDLETIME")
                && time_between(valkey, hotkeep).is_some_and(|between| between <= 1)
        },
    },
    KnownDifference {
        command: "XPENDING",
        reason: "the clock goes on between the two servers, up to a second is accepted",
        is_expected: |_, valkey, hotkeep| has_same_stream(valkey, hotkeep),
    },
    KnownDifference {
        command: "XINFO",
        reason: "as for XPENDING, and each server keeps streams in its own tree",
        is_expected: |_, valkey, hotkeep| has_same_stream(valkey, hotkeep),
    },
    KnownDifference {
        command: "PHPREFIXES",
        reason: "the order of the fields is not fixed, everything else must be the same",
        is_expected: |_, valkey, hotkeep| has_same_prefixes(valkey, hotkeep),
    },
    KnownDifference {
        command: "HELLO",
        reason: "each server describes itself, only the protocol must be the same",
        is_expected: |_, valkey, hotkeep| {
            let version = protocol(valkey);
            version.is_some() && version == protocol(hotkeep)
        },
    },
    KnownDifference {
        command: "INFO",
        reason: "each server describes itself, only the kind of reply must be the same",
        is_expected: |_, valkey, hotkeep| valkey[0] == hotkeep[0] && b"$=".contains(&valkey[0]),
    },
    KnownDifference {
        command: "HGETALL",
        reason: "the order of the fields is not fixed, everything else must be the same",
        is_expected: |_, valkey, hotkeep| is_same_sorted(valkey, hotkeep, 2),
    },
    KnownDifference {
        command: "HKEYS",
        reason: "the order of the fields is not fixed, everything else must be the same",
        is_expected: |_, valkey, hotkeep| is_same_sorted(valkey, hotkeep, 1),
    },
    KnownDifference {
        command: "HVALS",
        reason: "the order of the values is not fixed, everything else must be the same",
        is_expected: |_, valkey, hotkeep| is_same_sorted(valkey, hotkeep, 1),
    },
    KnownDifference {
        command: "SMEMBERS",
        reason: "the order of the members is not fixed, everything else must be the same",
        is_expected: |_, valkey, hotkeep| is_same_sorted(valkey, hotkeep, 1),
    },
    KnownDifference {
        command: "SPOP",
        reason: "the order of the members is not fixed, everything else must be the same",
        is_expected: |_, valkey, hotkeep| is_same_sorted(valkey, hotkeep, 1),
    },
    other_digits("ZADD"),
    other_digits("ZINCRBY"),
    other_digits("ZSCORE"),
    other_digits("ZRANGE"),
    other_digits("ZRANGEBYSCORE"),
    other_digits("ZREVRANGE"),
    KnownDifference {
        command: "PTTL",
        reason: "the clock goes on between the two servers, up to a second is accepted",
        is_expected: |_, valkey, hotkeep| {
            time_between(valkey, hotkeep).is_some_and(|between| between <= 1000)
        },
    },
    KnownDifference {
        command: "PEXPIRETIME",
        reason: "the clock goes on between the two servers, up to a second is accepted",
        is_expected: |_, valkey, hotkeep| {
            time_between(valkey, hotkeep).is_some_and(|between| between <= 1000)
        },
    },
    KnownDifference {
        command: "EXPIRETIME",
        reason: "the clock goes on between the two servers, up to a second is accepted",
        is_expected: |_, valkey, hotkeep| {
            time_between(valkey, hotkeep).is_some_and(|between| between <= 1)
        },
    },
    KnownDifference {
        command: "TTL",
        reason: "the clock goes on between the two servers, a second is accepted for a fixed end",
        is_expected: |_, valkey, hotkeep| {
            read_time(valkey) > Some(FAR) && time_between(valkey, hotkeep) == Some(1)
        },
    },
    KnownDifference {
        command: "HPTTL",
        reason: "the clock goes on between the two servers, up to a second is accepted",
        is_expected: |_, valkey, hotkeep| has_near_times(valkey, hotkeep, 0, 1000),
    },
    KnownDifference {
        command: "HPEXPIRETIME",
        reason: "the clock goes on between the two servers, up to a second is accepted",
        is_expected: |_, valkey, hotkeep| has_near_times(valkey, hotkeep, 0, 1000),
    },
    KnownDifference {
        command: "HEXPIRETIME",
        reason: "the clock goes on between the two servers, up to a second is accepted",
        is_expected: |_, valkey, hotkeep| has_near_times(valkey, hotkeep, 0, 1),
    },
    KnownDifference {
        command: "HTTL",
        reason: "the clock goes on between the two servers, a second is accepted for a fixed end",
        is_expected: |_, valkey, hotkeep| has_near_times(valkey, hotkeep, FAR, 1),
    },
    other_digits("ZMSCORE"),
    other_digits("ZPOPMIN"),
    other_digits("ZPOPMAX"),
    other_digits("ZREVRANGEBYSCORE"),
    rounded_sum("INCRBYFLOAT"),
    rounded_sum("HINCRBYFLOAT"),
    any_order("SINTER"),
    any_order("SUNION"),
    any_order("SDIFF"),
    any_order("KEYS"),
    any_order("CLUSTER"),
    other_digits("ZRANK"),
    other_digits("ZREVRANK"),
    other_digits("ZUNION"),
    other_digits("ZINTER"),
    other_digits("ZDIFF"),
    other_digits("ZMPOP"),
    other_digits("BZPOPMIN"),
    other_digits("BZPOPMAX"),
    other_digits("BZMPOP"),
    any_choice("ZRANDMEMBER"),
    any_choice("SRANDMEMBER"),
    any_choice("HRANDFIELD"),
    any_choice("RANDOMKEY"),
    other_order("SSCAN"),
    KnownDifference {
        command: "ZSCAN",
        reason: "as for SCAN, and Valkey writes some scores with other digits",
        is_expected: is_same_scan,
    },
    other_order("SCAN"),
    other_order("HSCAN"),
    other_order("PHSCAN"),
    other_order("PHPATHSCAN"),
    KnownDifference {
        command: "PHGETALL",
        reason: "the order of the fields is not fixed, everything else must be the same",
        is_expected: |_, valkey, hotkeep| is_same_sorted(valkey, hotkeep, 2),
    },
    KnownDifference {
        command: "LASTSAVE",
        reason: "each server has its own time, only the form must be the same",
        is_expected: |_, valkey, hotkeep| time_between(valkey, hotkeep).is_some(),
    },
    KnownDifference {
        command: "MEMORY",
        reason: "each server uses its own memory, and Valkey keeps some ended keys as in DBSIZE",
        is_expected: |_, valkey, hotkeep| {
            let is_gone = hotkeep == b"$-1\r\n" || hotkeep == b"_\r\n";
            time_between(valkey, hotkeep).is_some() || is_gone && valkey.starts_with(b":")
        },
    },
    KnownDifference {
        command: "INCREX",
        reason: "as for INCRBYFLOAT, in the sum and in the step",
        is_expected: |words, valkey, hotkeep| {
            let sums = split_replies(valkey, 2).zip(split_replies(hotkeep, 2));
            has_word(words, b"BYFLOAT")
                && sums.is_some_and(|(valkey, hotkeep)| {
                    let sum = read_sum(&hotkeep[0]);
                    let mut pairs = valkey.iter().zip(&hotkeep);
                    pairs.all(|(valkey, hotkeep)| is_rounded(valkey, hotkeep, sum))
                })
        },
    },
    KnownDifference {
        command: "OBJECT",
        reason: "in Valkey the queued command that wrote a value holds it until EXEC ends",
        is_expected: |words, valkey, hotkeep| {
            has_word(words, b"REFCOUNT") && valkey == b":2\r\n" && hotkeep == b":1\r\n"
        },
    },
    KnownDifference {
        command: "DBSIZE",
        reason: "Valkey counts keys that MSETEX wrote with an end in the past until it cleans up",
        is_expected: |_, valkey, hotkeep| {
            time_between(valkey, hotkeep).is_some() && read_time(valkey) > read_time(hotkeep)
        },
    },
    KnownDifference {
        command: "FUNCTION",
        reason: "the order in LIST is not fixed, hotkeep shows other bytes for a word that is not UTF-8",
        is_expected: |words, valkey, hotkeep| {
            if valkey.starts_with(b"-ERR Unknown argument ") {
                return String::from_utf8_lossy(valkey).as_bytes() == hotkeep;
            }
            let sorted = sort_all(valkey);
            has_word(words, b"LIST") && sorted.is_some() && sorted == sort_all(hotkeep)
        },
    },
    KnownDifference {
        command: "CLUSTER",
        reason: "as for DBSIZE, for the keys of a slot",
        is_expected: |words, valkey, hotkeep| {
            if has_word(words, b"GETKEYSINSLOT") {
                let [(_, valkey), (_, hotkeep)] = [valkey, hotkeep].map(split_texts);
                return hotkeep.iter().all(|key| valkey.contains(key));
            }
            time_between(valkey, hotkeep).is_some() && read_time(valkey) > read_time(hotkeep)
        },
    },
    largest_number("EVAL"),
    largest_number("EVAL_RO"),
    largest_number("EVALSHA"),
    largest_number("EVALSHA_RO"),
    largest_number("FCALL"),
    largest_number("FCALL_RO"),
    any_set_order("SORT"),
    any_set_order("SORT_RO"),
    other_name("GEOSEARCH"),
    other_name("GEOSEARCHSTORE"),
    other_name("GEORADIUSBYMEMBER"),
    other_name("GEORADIUSBYMEMBER_RO"),
    other_places("GEOSEARCH"),
    other_places("GEORADIUS"),
    other_places("GEORADIUS_RO"),
    other_places("GEORADIUSBYMEMBER"),
    other_places("GEORADIUSBYMEMBER_RO"),
];

const TIMEOUTS: [&[u8]; 23] = [
    b"0.01",
    b"0.01",
    b"0.01",
    b"0.01",
    b"0.01",
    b"0.01",
    b"0.01",
    b"0.01",
    b"0.01",
    b"0.01",
    b"0.01",
    b"0.01",
    b"1e-2",
    b"+0.01",
    b"-1",
    b"-0.01",
    b"inf",
    b"nan",
    b"9223372036854775807",
    b"0.01 ",
    b" 0.01",
    b"text",
    b"",
];
const CHANNELS: [&[u8]; 5] = [b"a", b"a", b"A", b"\xff\0", b"\r\n"];
const LONG_TIMEOUTS: [&[u8]; 2] = [b"0", b"100.5"];
const BITS: [&[u8]; 10] = [
    b"0", b"0", b"0", b"1", b"1", b"1", b"2", b"-1", b"text", b"",
];
const BIT_PLACES: [&[u8]; 18] = [
    b"0",
    b"0",
    b"1",
    b"2",
    b"5",
    b"7",
    b"8",
    b"9",
    b"31",
    b"63",
    b"100",
    b"1000",
    b"-1",
    b"4294967296",
    b"9223372036854775808",
    b"+1",
    b"text",
    b"",
];
const COUNTED_BIT_PLACES: [&[u8]; 8] = [
    b"#0",
    b"#1",
    b"#2",
    b"#10",
    b"#-1",
    b"#4294967296",
    b"#",
    b"#text",
];
const BIT_KINDS: [&[u8]; 20] = [
    b"u1", b"u2", b"u8", b"u8", b"u16", b"u63", b"i1", b"i5", b"i8", b"i8", b"i32", b"i63", b"i64",
    b"i64", b"u64", b"i65", b"u0", b"I8", b"text", b"",
];
const BIT_OPERATIONS: [&[u8]; 9] = [
    b"AND", b"AND", b"OR", b"OR", b"XOR", b"XOR", b"NOT", b"text", b"",
];
const BIT_CHANGES: [&[u8]; 6] = [b"1", b"-1", b"5", b"100", b"-100", b"255"];

const LIST: Argument = One(&[LIST_KEY]);
const LIST_KEY: &[u8] = b"#1";
const SET: Argument = One(&[SET_KEY]);
const SET_KEY: &[u8] = b"#2";
const HASH: Argument = One(&[HASH_KEY]);
const HASH_KEY: &[u8] = b"#3";
const UNIQUE: Argument = One(&UNIQUE_KEYS);
const UNIQUE_KEYS: [&[u8]; 2] = [b"#4", b"#5"];
const GEO: Argument = One(&[WORLD_KEY, INLAND_KEY]);
const INLAND: Argument = One(&[INLAND_KEY]);
const WORLD_KEY: &[u8] = b"#6";
const INLAND_KEY: &[u8] = b"#7";
const STREAM: Argument = One(&[STREAM_KEY]);
const STREAM_KEY: &[u8] = b"#8";
const PATHS: Argument = One(&[PATHS_KEY]);
const PATHS_KEY: &[u8] = b"#9";
const DUMP: Argument = One(&[b"dump"]);
const DUMPED_KEYS: [&[u8]; 7] = [
    LIST_KEY, SET_KEY, HASH_KEY, WORLD_KEY, STREAM_KEY, STREAM_KEY, PATHS_KEY,
];
const RESTORED_KEYS: [&[u8]; 4] = [HASH_KEY, STREAM_KEY, STREAM_KEY, PATHS_KEY];
const RESTORE_TIMES: [&[u8]; 9] = [
    b"0", b"0", b"0", b"0", b"100000", b"300499", b"-1", b"text", b"",
];
const BLOCK_TIMES: [&[u8]; 6] = [b"1", b"10", b"10", b"-1", b"0.01", b"text"];
const LAST_ID: Argument = One(&START_IDS);
const GROUP: Argument = One(&[b"1", b"1", b"1", b"2", b"2", b"3"]);
const NEW_IDS: [&[u8]; 14] = [
    b"1-*", b"1-*", b"1-*", b"2-*", b"2-*", b"2-*", b"3-*", b"3-*", b"1", b"2-7", b"3-7", b"9-*",
    b"0-0", b"text",
];
const IDS: [&[u8]; 14] = [
    b"-", b"+", b"$", b"0", b"1", b"1-1", b"1-2", b"2", b"2-1", b"3", b"(1-1", b"(2", b"9", b"text",
];
const START_IDS: [&[u8]; 11] = [
    b"$",
    b"+",
    b"+9223372036854775807",
    b"0",
    b"1",
    b"1-1",
    b"2",
    b"2-1",
    b"3",
    b"9",
    b"text",
];
const EXACT_IDS: [&[u8]; 9] = [
    b"1-0", b"1-1", b"1-2", b"2-0", b"2-1", b"3-0", b"3-1", b"77", b"text",
];
const REFERENCES: [&[u8]; 4] = [b"KEEPREF", b"DELREF", b"ACKED", b"text"];
const IDLE_TIMES: [&[u8]; 5] = [b"0", b"0", b"0", b"3600000", b"text"];
const PATH_NAMES: [&[u8]; 9] = [
    b"1", b"1/2", b"1/2/3", b"12", b"2", b"1/", b"/1", b"1//2", b"",
];
const OTHER_KIND: Argument = One(&[LIST_KEY, SET_KEY, b"#4"]);
const GEO_ADD_OPTIONS: [&[u8]; 3] = [b"NX", b"XX", b"CH"];
const UNITS: [&[u8]; 10] = [
    b"m", b"km", b"km", b"km", b"km", b"ft", b"mi", b"mi", b"text", b"",
];
const WORLD_PLACES: [[&[u8]; 2]; 18] = [
    [b"0", b"85.05112878"],
    [b"90", b"85.05112878"],
    [b"180", b"85.05112878"],
    [b"-180", b"85.05112878"],
    [b"0", b"-85.05112878"],
    [b"-90", b"-85.05112878"],
    [b"180", b"-85.05112878"],
    [b"-180", b"-85.05112878"],
    [b"180", b"0"],
    [b"-180", b"0"],
    [b"179.9", b"0"],
    [b"-179.9", b"0.1"],
    [b"180", b"60"],
    [b"-180", b"60"],
    [b"0", b"0"],
    [b"-0.000001", b"0.000001"],
    [b"13.361389", b"38.115556"],
    [b"-122.4", b"-37.8"],
];
const INLAND_PLACES: [[&[u8]; 2]; 8] = [
    [b"0", b"0"],
    [b"0.000001", b"0"],
    [b"-0.000001", b"-0.000001"],
    [b"13.361389", b"38.115556"],
    [b"13.361390", b"38.115556"],
    [b"15.087269", b"37.502669"],
    [b"1.5e1", b"37"],
    [b"-10", b"50"],
];
const WRONG_PLACES: [[&[u8]; 2]; 6] = [
    [b"180.000001", b"0"],
    [b"0", b"-85.0511288"],
    [b"0", b"90"],
    [b"nan", b"0"],
    [b"0", b"text"],
    [b"", b""],
];
const SIZES: [&[u8]; 16] = [
    b"0", b"0.001", b"1", b"1", b"20", b"20", b"200", b"200", b"1000", b"1000", b"5000", b"30000",
    b"1e2", b"-1", b"nan", b"text",
];
const POLYGONS: [&str; 7] = [
    "4 -170 -50 170 -50 170 85 -170 85",
    "4 0 0 50 0 50 50 0 50",
    "3 -20 30 40 30 10 60",
    "5 0 0 60 0 60 60 30 40 0 60",
    "3 0 0 120 0 0 80",
    "2 0 0 1 1",
    "3 0 0 120 0 0 text",
];
const FOUND_COUNTS: [&[u8]; 9] = [b"1", b"1", b"2", b"2", b"3", b"100", b"0", b"-1", b"text"];
const NUMBERS: [&[u8]; 6] = [b"1", b"2", b"3", b"10", b"-1", b"1.5"];
const HASH_KEYS: [&[u8]; 4] = [b"01", b"02", b"03", b"010"];
const WORD_KEYS: [&[u8]; 3] = [b"!1", b"!2", b"!3"];
const PATTERNS: [&[u8]; 12] = [
    b"*", b"*", b"0*->a", b"0*->a", b"0*->", b"*->a", b"#", b"1", b"text", b"", b"**", b"!*",
];
const SORT_OPTIONS: [&[u8]; 9] = [
    b"ASC", b"DESC", b"ALPHA", b"LIMIT", b"BY", b"BY", b"GET", b"GET", b"STORE",
];
const IFNE: Argument = One(&[b"IFNE"]);
const FEW_TEXTS: [&[u8]; 2] = [b"text", b"1"];
const CONDITIONS: [&[u8]; 9] = [
    b"IFEQ", b"IFEQ", b"IFNE", b"IFNE", b"NX", b"NX", b"XX", b"XX", b"text",
];
const EQUAL_OPTIONS: [&[u8]; 6] = [b"IFEQ", b"IFEQ", b"IFNE", b"IFNE", b"text", b""];
const STEP_OPTIONS: [&[u8]; 14] = [
    b"BYINT",
    b"BYINT",
    b"BYFLOAT",
    b"LBOUND",
    b"UBOUND",
    b"SATURATE",
    b"NX",
    b"XX",
    b"EX",
    b"PX",
    b"EXAT",
    b"PXAT",
    b"PERSIST",
    b"ENX",
];
const PAIR_OPTIONS: [&[u8]; 7] = [b"NX", b"XX", b"EX", b"PX", b"EXAT", b"PXAT", b"KEEPTTL"];
const KEY_CONDITIONS: [&[u8]; 2] = [b"NX", b"XX"];
const FIELD_CONDITIONS: [&[u8]; 2] = [b"FNX", b"FXX"];
const FIELD_TIMES: [&[u8]; 5] = [b"EX", b"PX", b"EXAT", b"PXAT", b"KEEPTTL"];
const FIELD_OPTIONS: [&[u8]; 10] = [
    b"EX", b"PX", b"EXAT", b"PXAT", b"PERSIST", b"KEEPTTL", b"NX", b"XX", b"FNX", b"FXX",
];
const LCS_OPTIONS: [&[u8]; 5] = [b"LEN", b"IDX", b"IDX", b"MINMATCHLEN", b"WITHMATCHLEN"];
const FIELDS_WORDS: [&[u8]; 5] = [b"FIELDS", b"FIELDS", b"FIELDS", b"FIELDS", b"text"];
const INFO_NAMES: [&[u8]; 4] = [b"LIB-NAME", b"LIB-VER", b"text", b""];
const SWITCHES: [&[u8]; 4] = [b"ON", b"OFF", b"text", b""];

const SAME_SCORE: Argument = One(&[SAME_SCORE_KEY]);
const SAME_SCORE_KEY: &[u8] = b"SAME";
const LEAST_NAME: Argument = One(&LEAST_NAMES);
const MOST_NAME: Argument = One(&MOST_NAMES);
const EXPIRY_OPTIONS: [&[u8]; 4] = [b"NX", b"XX", b"GT", b"LT"];
const RANGE_OPTIONS: [&[u8]; 3] = [b"REV", b"WITHSCORES", b"XX"];
const ALL_RANGE_OPTIONS: [&[u8]; 5] = [b"BYSCORE", b"BYLEX", b"REV", b"WITHSCORES", b"XX"];
const LEAST_NAMES: [&[u8]; 12] = [
    b"-", b"-", b"-", b"-", b"[", b"(", b"[A", b"(A", b"(\r\n", b"+", b"a", b"",
];
const MOST_NAMES: [&[u8]; 12] = [
    b"+", b"+", b"+", b"+", b"[a", b"(a", b"[A", b"(\xff\0", b"[text", b"-", b"text", b"",
];
const ENDS: [&[u8]; 8] = [b"MIN", b"MIN", b"MIN", b"MAX", b"MAX", b"MAX", b"text", b""];
const SUMS: [&[u8]; 8] = [b"SUM", b"SUM", b"MIN", b"MIN", b"MAX", b"MAX", b"text", b""];
const WRONG_TIMES: [&[u8]; 8] = [
    b"0",
    b"-1",
    b"-100000",
    b"9223372036854775807",
    b"9223372036854775808",
    b"+100000",
    b"text",
    b"",
];
const KEYS: [&[u8]; 8] = [
    b"",
    b"a",
    b"A",
    b"b",
    b"key",
    b"two words",
    b"\xff\0",
    b"\r\n",
];
const FIELDS: [&[u8]; 5] = [b"", b"a", b"A", b"\xff\0", b"\r\n"];
const PROTOCOLS: [&[u8]; 9] = [b"2", b"3", b"3", b"3", b"1", b"4", b"03", b"", b"three"];
const NAMES: [&[u8]; 16] = [
    b"",
    b"name",
    b"name",
    b"Name-1:x|'\"%s",
    b"!~",
    &[b'n'; 200],
    &[b'n'; 5000],
    b"two words",
    b" ",
    b"name\n",
    b"a\r\nb",
    b"two words\0",
    b"\x1f",
    b"\x7f",
    b"\xff\xfe",
    &[b' '; 5000],
];
const SUBCOMMANDS: [&[u8]; 16] = [
    b"",
    b"text",
    b"SETNAMES",
    b"SETNAM",
    b"SETNAME ",
    b"two words",
    b"a\r\nb",
    b"\0",
    b"a\0b",
    b"\xff\xfe'%s",
    &[b'x'; 127],
    &[b'x'; 128],
    &[b'x'; 129],
    &[b'x'; 5000],
    &[b'\n'; 5000],
    &[0; 5000],
];
const OPTIONS: [&[u8]; 10] = [
    b"EX", b"PX", b"NX", b"XX", b"KEEPTTL", b"GET", b"EXAT", b"PXAT", b"IFEQ", b"IFNE",
];
const USED_DATABASE: Argument = One(&USED_DATABASES);
const USED_DATABASES: [&[u8]; 3] = [b"0", b"1", b"2"];
const DATABASES: [&[u8]; 16] = [
    b"0",
    b"0",
    b"0",
    b"-0",
    b"00",
    b"+0",
    b" 0",
    b"0.0",
    b"16",
    b"-1",
    b"2147483648",
    b"4294967296",
    b"9223372036854775808",
    b"text",
    b"",
    b"0\0",
];
const USERS: [&[u8]; 5] = [b"default", b"default", b"Default", b"name", b""];
const CURSORS: [&[u8]; 26] = [
    b"0",
    b"0",
    b"0",
    b"0",
    b"0",
    b"0",
    b"0",
    b"0",
    b"0",
    b"0",
    b"0",
    b"0",
    b"0",
    b"0",
    b"0",
    b"0",
    b"00",
    b"+0",
    b"-0",
    b" 0",
    b"0 ",
    b"0.0",
    b"18446744073709551616",
    b"text",
    b"",
    b"0\0",
];
const SCAN_COUNTS: [&[u8]; 14] = [
    b"1",
    b"1",
    b"2",
    b"3",
    b"10",
    b"100",
    b"100",
    b"1000",
    b"0",
    b"-1",
    b"+1",
    b"9223372036854775808",
    b"text",
    b"",
];
const KINDS: [&[u8]; 8] = [
    b"string", b"hash", b"list", b"set", b"zset", b"stream", b"text", b"",
];
const PATTERN_BYTES: &[u8] = b"aAbkey***???[[]]^-\\";
const NAME_BYTES: &[u8] = b"aAb[]^-\\*?";
const CHANGES: [&[u8]; 14] = [
    b"1",
    b"1",
    b"-1",
    b"-1",
    b"0",
    b"9223372036854775806",
    b"9223372036854775807",
    b"-9223372036854775807",
    b"-9223372036854775808",
    b"9223372036854775808",
    b"-9223372036854775809",
    b"+1",
    b"text",
    b"",
];
const COUNTS: [&[u8]; 18] = [
    b"0",
    b"0",
    b"100",
    b"100",
    b"100",
    b"100",
    b"100",
    b"100",
    b"9223372036854775807",
    b"9223372036854775808",
    b"-0",
    b"-1",
    b"-9223372036854775808",
    b"+1",
    b"01",
    b"1.0",
    b"text",
    b"",
];
const POSITIONS: [&[u8]; 27] = [
    b"0",
    b"0",
    b"0",
    b"0",
    b"0",
    b"0",
    b"1",
    b"1",
    b"2",
    b"3",
    b"5",
    b"-1",
    b"-1",
    b"-1",
    b"-1",
    b"-1",
    b"-1",
    b"-2",
    b"-2",
    b"-3",
    b"-5",
    b"9223372036854775807",
    b"9223372036854775808",
    b"-9223372036854775808",
    b"-9223372036854775809",
    b"text",
    b"",
];
const TIMES: [&[u8]; 25] = [
    b"100000",
    b"100000",
    b"100000",
    b"200000",
    b"200000",
    b"300499",
    b"300499",
    b"9000000000000000",
    b"9000000000000000499",
    b"9223372036854775",
    b"9223372036854776",
    b"9223372036854775807",
    b"9223372036854775808",
    b"0",
    b"-0",
    b"-1",
    b"-100000",
    b"-9223372036854775",
    b"-9223372036854776",
    b"-9223372036854775808",
    b"",
    b"NX",
    b"+100000",
    b"0100000",
    b"100000.0",
];
const END_TIMES: [&[u8]; 17] = [
    b"32503680000",
    b"32503680000",
    b"32503680000",
    b"32503680000000",
    b"32503680000000",
    b"32503680000000",
    b"32503680000499",
    b"9223372036854775",
    b"9223372036854776",
    b"9223372036854775807",
    b"9223372036854775808",
    b"1",
    b"0",
    b"-1",
    b"-9223372036854775808",
    b"text",
    b"",
];
const STEPS: [&[u8]; 25] = [
    b"0.25", b"0.25", b"-0.25", b"0.5", b"-0.75", b"1", b"-1", b"1.5", b"-2.25", b"3.0", b"1e2",
    b"1.25e2", b"0x10", b"0", b"-0", b"+1", b"0.1", b"inf", b"-inf", b"nan", b"1e5000", b"text",
    b"", b" 1", b"1 ",
];
const RANDOM_COUNTS: [&[u8]; 17] = [
    b"0",
    b"1",
    b"1",
    b"2",
    b"2",
    b"3",
    b"100",
    b"-1",
    b"-2",
    b"-5",
    b"-100",
    b"9223372036854775807",
    b"9223372036854775808",
    b"-9223372036854775808",
    b"+1",
    b"text",
    b"",
];
const FLUSH_OPTIONS: [&[u8]; 4] = [b"ASYNC", b"SYNC", b"text", b""];
const PLACES: [&[u8]; 8] = [
    b"BEFORE", b"BEFORE", b"BEFORE", b"AFTER", b"AFTER", b"AFTER", b"text", b"",
];
const SIDES: [&[u8]; 10] = [
    b"LEFT", b"LEFT", b"LEFT", b"LEFT", b"RIGHT", b"RIGHT", b"RIGHT", b"RIGHT", b"text", b"",
];
const ADD_OPTIONS: [&[u8]; 6] = [b"NX", b"XX", b"GT", b"LT", b"CH", b"INCR"];
const SCORES: [&str; 63] = [
    "0",
    "0",
    "0",
    "1",
    "1",
    "1",
    "1",
    "1",
    "1",
    "2",
    "2",
    "2",
    "2",
    "3",
    "3",
    "-1",
    "-1",
    "1.5",
    "1.5",
    "-2.5",
    "0.1",
    "0.2",
    "1e2",
    "1E+2",
    "-1e-3",
    "1e-5",
    "1.5e-7",
    "123456789012",
    "1e15",
    "1e17",
    "1e20",
    "1e21",
    "1.5e300",
    "0.30000000000000004",
    "1234567.8901234567",
    "9007199254740993",
    "4611686018427387904",
    "4611686018427388000",
    "9223372036854775807",
    "-9223372036854775808",
    "1.7976931348623157e308",
    "-1.7976931348623157e308",
    "2.2250738585072014e-308",
    "5e-324",
    "-5e-324",
    "-0",
    "-0",
    "-0.0",
    "inf",
    "inf",
    "+inf",
    "-inf",
    "-inf",
    "Infinity",
    "-INF",
    "0x10",
    "0x1.8p1",
    "-0XfF",
    "0x1p-1022",
    "+1",
    "01",
    ".5",
    "5.",
];
const WRONG_SCORES: [&str; 17] = [
    "1.7976931348623159e308",
    "1e-400",
    "1e400",
    "0x",
    ".",
    "1e",
    "1.0.0",
    "--1",
    "1,5",
    "infinit",
    "nan",
    "-nan",
    "text",
    "",
    "1 ",
    "1\n",
    "two words",
];
const TEXTS: [&[u8]; 26] = [
    b"",
    b"text",
    b"two words",
    b"\xff\xfe\0\x80",
    b"a\r\nb",
    b"\n",
    &[b'x'; 200],
    b"0",
    b"1",
    b"-1",
    b"-0",
    b"+1",
    b"01",
    b"-01",
    b" 1",
    b"1 ",
    b"1\n",
    b"1.0",
    b"9223372036854775806",
    b"9223372036854775807",
    b"9223372036854775808",
    b"-9223372036854775807",
    b"-9223372036854775808",
    b"-9223372036854775809",
    b"+9223372036854775807",
    b"09223372036854775807",
];

#[derive(Clone, Copy)]
enum Argument {
    Any(&'static [&'static [u8]]),
    BitFields,
    Center,
    Change,
    Conditions,
    CopyOptions,
    Count,
    Counted,
    CountedFieldPairs,
    CountedFields,
    CountedIds,
    CountedPairs,
    Cursor,
    Database,
    Field,
    FieldOptions,
    Fields,
    FoundOptions,
    GeoPlace,
    GetOptions,
    Key,
    Keys,
    Least,
    Limit,
    Most,
    NamePairs,
    NamedPlaces,
    Numbers,
    One(&'static [&'static [u8]]),
    Options,
    Pairs,
    Pattern,
    PlaceOptions,
    Position,
    Protocol,
    Radius,
    ReadCount,
    ScanOptions,
    Score,
    ScoredFields,
    ScoredTexts,
    SetName,
    Several(&'static [&'static [u8]]),
    Shape,
    SomeIds,
    SortOptions,
    Subcommand,
    Text,
    Texts,
    Time,
    Trim,
    UniqueTime,
    User,
    Weights,
    Word,
}

const LOWEST: &str = ":-9223372036854775808\r\n";
const HIGHEST: &str = ":9223372036854775807\r\n";
const NO_HASH: &[u8] = b"ffffffffffffffffffffffffffffffffffffffff";
const HASHES: [&[u8]; 6] = [b"hash", b"hash", b"hash", b"hash", NO_HASH, b"text"];
const LIBRARIES: [&str; 3] = ["one", "two", "Two"];
const FUNCTIONS: [&str; 3] = ["first", "second", "First"];
const FUNCTION_FLAGS: [&str; 6] = [
    "",
    "",
    "'no-writes'",
    "'allow-oom', 'no-writes'",
    "'allow-stale'",
    "'text'",
];
const SCRIPT_STARTS: [&str; 10] = [
    "",
    "",
    "",
    "",
    "redis.setresp(3) ",
    "redis.setresp(3) ",
    "redis.setresp(2) ",
    "#!lua\n",
    "#!lua flags=no-writes\n",
    "#!lua flags=allow-oom,allow-stale\n",
];
const HELPERS: &str = "local function shape(x) if type(x) ~= 'table' then return type(x) end \
    if x.err then return 'error' end local n = 0 for _ in ipairs(x) do n = n + 1 end return n end \
    local function text() return (string.gsub(ARGV[1] or 'text', '%z', '')) end \
    local function number() local n = tonumber(ARGV[1]) return n and n < 2^63 and n or 1.5 end ";
const SCRIPT_CALLS: [&str; 4] = ["redis.call", "redis.call", "redis.pcall", "server.pcall"];
const SCRIPT_STATEMENTS: [&str; 10] = [
    "r[#r + 1] = CALL ",
    "r[#r + 1] = CALL ",
    "r[#r + 1] = CALL ",
    "CALL ",
    "if r[1] then r[#r + 1] = CALL else r[#r + 1] = CALL end ",
    "if tonumber(ARGV[1]) then r[#r + 1] = CALL end ",
    "for i = 1, 3 do r[#r + 1] = CALL end ",
    "for i, key in ipairs(KEYS) do r[i] = redis.call('TYPE', key) end ",
    "do local x = CALL if type(x) == 'table' then \
        for _, part in ipairs(x) do r[#r + 1] = part end else r[#r + 1] = tostring(x) end end ",
    "do local ok, x = pcall(function() return CALL end) r[#r + 1] = ok r[#r + 1] = x end ",
];
const SCRIPT_ENDS: [&str; 34] = [
    "return r",
    "return r",
    "return r",
    "return r",
    "return r[1]",
    "return r[1]",
    "return r[1]",
    "return r[#r]",
    "return {r, r[1], {r[2], {r}}}",
    "return #r",
    "return type(r[1])",
    "for i, x in ipairs(r) do if type(x) == 'table' then r[i] = x.err or x end end \
        return cjson.encode(r)",
    "return redis.status_reply(text())",
    "return redis.error_reply(text())",
    "return {ok = text()}",
    "return {err = text()}",
    "return {r[1], redis.error_reply('MY text'), redis.status_reply('fine')}",
    "return number()",
    "return tostring(number())",
    "return {1, 2.9, -2.9, false, true, 'x', nil, 3}",
    "return {double = 1.5}",
    "return {{double = -0.1}, {map = {a = {1, true}}}, {set = {a = true}}}",
    "return {map = {a = {double = 3}}}",
    "return {set = {[1] = true}}",
    "return {big_number = '12345678901234567890'}",
    "return {verbatim_string = {format = 'txt', string = 'x'}}",
    "return true",
    "return false",
    "return nil",
    "return {{}, {{}}, ''}",
    "error('text')",
    "error({err = 'MY text'})",
    "return KEYS",
    "return ARGV",
];
const SCRIPT_KEYS: [&[u8]; 11] = [
    SAME_SCORE_KEY,
    LIST_KEY,
    SET_KEY,
    HASH_KEY,
    b"#4",
    b"#5",
    WORLD_KEY,
    INLAND_KEY,
    STREAM_KEY,
    PATHS_KEY,
    b"1",
];
const SCRIPT_COMMANDS: &[(usize, &[u8], &[Argument])] = &[
    (
        4,
        b"SCRIPT",
        &[One(&[b"EXISTS"]), One(&HASHES), One(&HASHES)],
    ),
    (1, b"SCRIPT", &[One(&[b"EXISTS"])]),
    (2, b"SCRIPT", &[One(&[b"FLUSH"]), Any(&FLUSH_OPTIONS)]),
    (2, b"SCRIPT", &[One(&[b"FLUSH"])]),
    (2, b"SCRIPT", &[Subcommand]),
    (4, b"FUNCTION", &[One(&[b"DELETE"]), LIBRARY]),
    (2, b"FUNCTION", &[One(&[b"FLUSH"]), Any(&FLUSH_OPTIONS)]),
    (2, b"FUNCTION", &[One(&[b"FLUSH"])]),
    (6, b"FUNCTION", &[One(&[b"LIST"]), Any(&[b"WITHCODE"])]),
    (
        6,
        b"FUNCTION",
        &[
            One(&[b"LIST"]),
            One(&[b"LIBRARYNAME"]),
            One(&[b"one", b"t*", b"T*", b"*", b"text", b""]),
            Any(&[b"WITHCODE", b"text"]),
        ],
    ),
    (2, b"FUNCTION", &[One(&[b"STATS", b"text", b""])]),
    (4, b"EVALSHA", &[One(&HASHES), POSITIONS_OF_KEYS, Fields]),
    (4, b"EVALSHA_RO", &[One(&HASHES), POSITIONS_OF_KEYS, Fields]),
    (4, b"FCALL", &[FUNCTION, POSITIONS_OF_KEYS, Fields]),
    (4, b"FCALL_RO", &[FUNCTION, POSITIONS_OF_KEYS, Fields]),
];
const LIBRARY: Argument = One(&[b"one", b"two", b"Two", b"text", b""]);
const FUNCTION: Argument = One(&[b"first", b"second", b"First", b"text"]);
const POSITIONS_OF_KEYS: Argument = One(&[b"0", b"1", b"1", b"2", b"-1", b"9", b"text"]);

type IsExpected = fn(&[Vec<u8>], &[u8], &[u8]) -> bool;

struct KnownDifference {
    command: &'static str,
    reason: &'static str,
    is_expected: IsExpected,
}

struct Random(u64);

#[derive(Clone)]
struct Step {
    connection: usize,
    with_last: bool,
    words: Vec<Vec<u8>>,
}

struct Server {
    child: Child,
    port: u16,
    dir: PathBuf,
    hidden_ports: Vec<u16>,
    other_port: Option<u16>,
    is_replica: bool,
}

struct Script {
    text: String,
    keys: Vec<Vec<u8>>,
    values: Vec<Vec<u8>>,
}

struct Difference {
    position: usize,
    valkey: String,
    hotkeep: String,
}

impl Random {
    fn new(seed: u64) -> Random {
        Random((seed + 1).wrapping_mul(0x9e3779b97f4a7c15))
    }

    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % limit
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

impl Server {
    fn start(variable: &str) -> io::Result<Server> {
        Server::start_with(variable, "alone", &[])
    }

    fn start_with(variable: &str, name: &str, options: &[&str]) -> io::Result<Server> {
        let binary = env::var_os(variable)
            .ok_or_else(|| io::Error::other(format!("{variable} is not set")))?;
        let dir = env::temp_dir().join(format!("compare-{}-{variable}-{name}", process::id()));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        drop(listener);
        fs::create_dir(&dir)?;
        let child = Command::new(absolute(binary)?)
            .args(["--port", &port.to_string()])
            .args(options)
            .current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .inspect_err(|_| drop(fs::remove_dir(&dir)))?;
        let server = Server {
            child,
            port,
            dir,
            hidden_ports: Vec::new(),
            other_port: None,
            is_replica: false,
        };
        let deadline = Instant::now() + TIMEOUT;
        while let Err(error) = server.ping() {
            if Instant::now() > deadline {
                let text = format!("{variable} does not answer: {error}");
                return Err(io::Error::other(text));
            }
            sleep(Duration::from_millis(10));
        }
        Ok(server)
    }

    fn connect(&self) -> io::Result<BufReader<TcpStream>> {
        Server::connect_to(self.port)
    }

    fn open(&self, connection: usize) -> io::Result<BufReader<TcpStream>> {
        let is_other = connection >= OTHER;
        Server::connect_to(self.other_port.filter(|_| is_other).unwrap_or(self.port))
    }

    fn connect_to(port: u16) -> io::Result<BufReader<TcpStream>> {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let stream = TcpStream::connect_timeout(&address, TIMEOUT)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        stream.set_nodelay(true)?;
        Ok(BufReader::new(stream))
    }

    fn hide_port(&self, reply: &mut Vec<u8>) {
        for (number, port) in self.hidden_ports.iter().enumerate() {
            let port = format!("127.0.0.1:{port}").into_bytes();
            let name = format!("hidden port {number:3}");
            while let Some(place) = reply.windows(port.len()).position(|part| part == port) {
                reply.splice(place..place + port.len(), name.bytes());
            }
        }
    }

    fn ping(&self) -> io::Result<()> {
        let mut connection = self.connect()?;
        connection.get_mut().write_all(PING)?;
        read_reply(&mut connection, &mut Vec::new())
    }

    fn connect_alone(&self) -> io::Result<BufReader<TcpStream>> {
        let mut connection = self.connect()?;
        let requests =
            LEFT.map(|words| request(&words.iter().map(|&word| word.into()).collect::<Vec<_>>()));
        let deadline = Instant::now() + TIMEOUT;
        loop {
            connection.get_mut().write_all(&requests.concat())?;
            let mut replies = Vec::new();
            for _ in LEFT {
                read_reply(&mut connection, &mut replies)?;
            }
            if is_alone(&replies, !self.hidden_ports.is_empty()) {
                return Ok(connection);
            }
            if Instant::now() > deadline {
                let replies = replies.escape_ascii();
                let text = format!("clients of the sequence before are left: {replies}");
                return Err(io::Error::other(text));
            }
            sleep(Duration::from_millis(1));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn is_alone(replies: &[u8], is_in_cluster: bool) -> bool {
    let is_client = |line: &&[u8]| {
        let has = |part: &[u8]| line.windows(part.len()).any(|bytes| bytes == part);
        let is_server = has(b" cmd=NULL ") || has(b" flags=M") || has(b" flags=S");
        has(b" addr=") && !(is_in_cluster && is_server)
    };
    // A server of a cluster can be a client of hotkeep that has sent no command.
    let clients = replies
        .split(|byte| *byte == b'\n')
        .filter(is_client)
        .count();
    clients == 1 && replies.ends_with(NO_CHANNELS)
}

fn read_reply(input: &mut impl BufRead, reply: &mut Vec<u8>) -> io::Result<()> {
    let start = reply.len();
    input.read_until(b'\n', reply)?;
    let line = reply[start..].strip_suffix(b"\r\n");
    let line = line.ok_or(ErrorKind::UnexpectedEof)?;
    let (kind, rest) = line.split_first().ok_or(ErrorKind::InvalidData)?;
    if b"+-:_,#(".contains(kind) {
        return Ok(());
    }
    let count = str::from_utf8(rest).ok().and_then(|text| text.parse().ok());
    let count: i64 = count.ok_or(ErrorKind::InvalidData)?;
    let parts = match kind {
        b'$' | b'!' | b'=' if count < 0 => 0,
        b'$' | b'!' | b'=' => {
            let length = count as u64 + 2;
            if input.take(length).read_to_end(reply)? as u64 != length {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            0
        }
        b'*' | b'~' | b'>' => count,
        b'%' => count * 2,
        b'|' => count * 2 + 1,
        _ => return Err(ErrorKind::InvalidData.into()),
    };
    (0..parts).try_for_each(|_| read_reply(input, reply))
}

fn protocol(reply: &[u8]) -> Option<&[u8]> {
    let name = b"$5\r\nproto\r\n:";
    let place = reply.windows(name.len()).position(|part| part == name)?;
    reply[place + name.len()..]
        .split(|byte| *byte == b'\r')
        .next()
}

fn sort_fields(reply: &[u8], parts: usize) -> Option<(&[u8], Vec<Vec<u8>>)> {
    let end = reply.iter().position(|byte| *byte == b'\n')? + 1;
    let (count, mut rest) = reply.split_at(end);
    let mut fields = Vec::new();
    while !rest.is_empty() {
        let mut field = Vec::new();
        for _ in 0..parts {
            read_reply(&mut rest, &mut field).ok()?;
        }
        fields.push(field);
    }
    fields.sort();
    Some((count, fields))
}

fn is_same_sorted(valkey: &[u8], hotkeep: &[u8], parts: usize) -> bool {
    let sorted = sort_fields(valkey, parts);
    sorted.is_some() && sorted == sort_fields(hotkeep, parts)
}

const fn largest_number(command: &'static str) -> KnownDifference {
    KnownDifference {
        command,
        reason: "Valkey turns 2^63 of Lua into the lowest number, hotkeep into the highest",
        is_expected: |_, valkey, hotkeep| {
            let shown = String::from_utf8_lossy(valkey).replace(LOWEST, HIGHEST);
            shown == String::from_utf8_lossy(hotkeep).replace(LOWEST, HIGHEST)
        },
    }
}

fn sort_all(reply: &[u8]) -> Option<Vec<u8>> {
    let kind = *reply.first()?;
    if !b"*%~".contains(&kind) {
        return Some(reply.to_vec());
    }
    let (count, parts) = sort_fields(reply, 1)?;
    let parts: Option<Vec<_>> = parts.iter().map(|part| sort_all(part)).collect();
    let mut parts = parts?;
    parts.sort();
    Some([count, &parts.concat()].concat())
}

fn split_lines(reply: &[u8]) -> Vec<&[u8]> {
    reply.split(|byte| *byte == b'\n').collect()
}

const fn other_digits(command: &'static str) -> KnownDifference {
    KnownDifference {
        command,
        reason: "Valkey writes some scores with other digits, the numbers must be the same",
        is_expected: |_, valkey, hotkeep| has_other_digits(valkey, hotkeep),
    }
}

fn has_other_digits(valkey: &[u8], hotkeep: &[u8]) -> bool {
    let [valkey, hotkeep] =
        [valkey, hotkeep].map(|reply| reply.split(|byte| *byte == b'\n').collect::<Vec<_>>());
    valkey.len() == hotkeep.len()
        && valkey.iter().zip(&hotkeep).all(|(valkey, hotkeep)| {
            valkey == hotkeep
                || valkey.starts_with(b"$") && hotkeep.starts_with(b"$")
                || is_same_score(valkey, hotkeep)
        })
}

fn is_same_score(valkey: &[u8], hotkeep: &[u8]) -> bool {
    let scores = read_score(valkey).zip(read_score(hotkeep));
    scores.is_some_and(|((valkey, digits), (hotkeep, fewest))| {
        valkey == hotkeep && digits != fewest && digits.len() >= fewest.len()
    })
}

fn read_score(line: &[u8]) -> Option<(f64, String)> {
    let text = str::from_utf8(line)
        .ok()?
        .trim_end()
        .trim_start_matches(',');
    let digits = text.split('e').next()?.replace(['-', '.'], "");
    Some((text.parse().ok()?, digits.trim_matches('0').into()))
}

fn read_dump(reply: &[u8]) -> Option<&[u8]> {
    let end = reply.iter().position(|byte| *byte == b'\n')? + 1;
    let is_dump = reply.starts_with(b"$") && !reply.starts_with(b"$-1");
    reply[end..].strip_suffix(b"\r\n").filter(|_| is_dump)
}

/// The words with the value that the server dumped in place of its name.
fn with_dump(words: &[Vec<u8>], dump: &[u8]) -> Vec<Vec<u8>> {
    let mut words = words.to_vec();
    if is_one_of(&words, &["RESTORE"])
        && let Some(word) = words.get_mut(3)
    {
        let is_broken = word.eq_ignore_ascii_case(b"broken");
        if is_broken || word.eq_ignore_ascii_case(b"dump") {
            *word = dump.to_vec();
        }
        if is_broken && let Some(last) = word.last_mut() {
            *last ^= 1;
        }
    }
    words
}

/// Only times and the size of the tree may differ. In the entries that wait for XACK the time
/// stands before the number of deliveries.
fn with_hash(mut words: Vec<Vec<u8>>, hash: &[u8]) -> Vec<Vec<u8>> {
    if is_one_of(&words, &["EVALSHA", "EVALSHA_RO", "SCRIPT"]) {
        for word in words.iter_mut().filter(|word| *word == b"hash") {
            *word = hash.to_vec();
        }
    }
    words
}

fn has_same_stream(valkey: &[u8], hotkeep: &[u8]) -> bool {
    let [valkey, hotkeep] = [valkey, hotkeep].map(split_lines);
    valkey.len() == hotkeep.len()
        && (0..valkey.len()).all(|place| {
            let before = place.checked_sub(1).map_or(&b""[..], |place| valkey[place]);
            let is_number = valkey[place].starts_with(b":") && hotkeep[place].starts_with(b":");
            let is_time = [
                &b"idle\r"[..],
                b"inactive\r",
                b"seen-time\r",
                b"active-time\r",
            ]
            .contains(&before)
                || valkey
                    .get(place + 1)
                    .is_some_and(|after| after.starts_with(b":"));
            valkey[place] == hotkeep[place]
                || is_number && before.starts_with(b"radix-tree-")
                || is_time
                    && time_between(valkey[place], hotkeep[place])
                        .is_some_and(|between| between <= 1000)
        })
}

fn has_same_prefixes(valkey: &[u8], hotkeep: &[u8]) -> bool {
    let [valkey, hotkeep] = [valkey, hotkeep].map(|reply| {
        let count = str::from_utf8(split_lines(reply)[0].strip_prefix(b"*")?).ok()?;
        split_replies(reply, count.trim_end().parse().ok()?)
    });
    valkey.zip(hotkeep).is_some_and(|(valkey, hotkeep)| {
        valkey.len() == hotkeep.len()
            && valkey.iter().zip(&hotkeep).all(|(valkey, hotkeep)| {
                let pairs = split_replies(valkey, 2).zip(split_replies(hotkeep, 2));
                pairs.is_some_and(|(valkey, hotkeep)| {
                    valkey[0] == hotkeep[0] && is_same_sorted(&valkey[1], &hotkeep[1], 2)
                })
            })
    })
}

fn read_time(reply: &[u8]) -> Option<u64> {
    let text = str::from_utf8(reply).ok()?;
    text.strip_prefix(':')?.trim_end().parse().ok()
}

fn time_between(valkey: &[u8], hotkeep: &[u8]) -> Option<u64> {
    Some(read_time(valkey)?.abs_diff(read_time(hotkeep)?))
}

fn has_near_times(valkey: &[u8], hotkeep: &[u8], least: u64, most: u64) -> bool {
    let [valkey, hotkeep] =
        [valkey, hotkeep].map(|reply| reply.split(|byte| *byte == b'\n').collect::<Vec<_>>());
    valkey.len() == hotkeep.len()
        && valkey.iter().zip(&hotkeep).all(|(valkey, hotkeep)| {
            valkey == hotkeep
                || read_time(valkey) > Some(least)
                    && time_between(valkey, hotkeep).is_some_and(|between| between <= most)
        })
}

fn is_one_of(words: &[Vec<u8>], names: &[&str]) -> bool {
    let mut names = names.iter();
    names.any(|name| words[0].eq_ignore_ascii_case(name.as_bytes()))
}

fn is_scan(words: &[Vec<u8>]) -> bool {
    is_one_of(words, &["SCAN", "HSCAN", "SSCAN", "ZSCAN"])
        || is_one_of(words, &["PHSCAN", "PHPATHSCAN"])
}

fn is_choice(words: &[Vec<u8>]) -> bool {
    is_one_of(
        words,
        &["SRANDMEMBER", "HRANDFIELD", "ZRANDMEMBER", "RANDOMKEY"],
    )
}

fn is_float_step(words: &[Vec<u8>]) -> bool {
    is_one_of(words, &["INCRBYFLOAT", "HINCRBYFLOAT"])
        || is_one_of(words, &["INCREX"]) && has_word(words, b"BYFLOAT")
}

fn has_word(words: &[Vec<u8>], name: &[u8]) -> bool {
    words.iter().any(|word| word.eq_ignore_ascii_case(name))
}

const fn any_set_order(command: &'static str) -> KnownDifference {
    KnownDifference {
        command,
        reason: "the order of a set is not fixed without sorting or for equal texts, LIMIT picks any part",
        is_expected: |words, valkey, hotkeep| {
            let mut pairs = words.windows(2);
            let is_any_order = pairs.any(|pair| {
                pair[0].eq_ignore_ascii_case(b"BY")
                    && (!pair[1].contains(&b'*') || has_word(words, b"ALPHA"))
            });
            let gets = words
                .iter()
                .filter(|word| word.eq_ignore_ascii_case(b"GET"));
            let parts = gets.count().max(1);
            let sorted = sort_fields(valkey, parts).zip(sort_fields(hotkeep, parts));
            is_any_order
                && words[1] != LIST_KEY
                && !has_word(words, b"STORE")
                && sorted.is_some_and(|(valkey, hotkeep)| {
                    valkey == hotkeep || has_word(words, b"LIMIT") && valkey.0 == hotkeep.0
                })
        },
    }
}

fn split_texts(reply: &[u8]) -> (Vec<u8>, Vec<Vec<u8>>) {
    let mut form = Vec::new();
    let mut texts = Vec::new();
    let mut rest = reply;
    while let Some(end) = rest.iter().position(|byte| *byte == b'\n') {
        let (line, after) = rest.split_at(end + 1);
        rest = after;
        let length = str::from_utf8(line).ok().and_then(|line| {
            let length = line.strip_prefix('$')?.trim_end();
            length.parse::<usize>().ok()
        });
        if let Some(length) = length {
            form.push(b'$');
            texts.push(rest[..length].to_vec());
            rest = &rest[length + 2..];
        } else if line.starts_with(b",") {
            form.push(b',');
            texts.push(line.to_vec());
        } else {
            form.extend(line);
        }
    }
    (form, texts)
}

const fn other_places(command: &'static str) -> KnownDifference {
    KnownDifference {
        command,
        reason: "Valkey misses places near the date line and the poles, equal distances have any order",
        is_expected: has_same_places,
    }
}

fn has_same_places(words: &[Vec<u8>], valkey: &[u8], hotkeep: &[u8]) -> bool {
    let [valkey, hotkeep] = [valkey, hotkeep].map(split_places);
    let Some((valkey, hotkeep)) = valkey.zip(hotkeep) else {
        return false;
    };
    let is_same_count = valkey.len() == hotkeep.len();
    if valkey.len() > hotkeep.len() || is_inland(words) && !is_same_count {
        return false;
    }
    let has_any = has_word(words, b"ANY");
    let has_order = has_word(words, b"ASC") || has_word(words, b"DESC");
    if !has_order && (has_any || !has_word(words, b"COUNT")) {
        return hotkeep.starts_with(&valkey);
    }
    if has_any {
        return true;
    }
    let is_farther = |one: &[u8], other: &[u8]| {
        let [one, other] = [one, other].map(read_distance);
        let mut orders = words.iter().rev();
        match orders.find(|word| is_one_of(&[word.to_vec()], &["ASC", "DESC"])) {
            Some(word) if word.eq_ignore_ascii_case(b"DESC") => one <= other,
            _ => one >= other,
        }
    };
    let has_count = has_word(words, b"COUNT");
    let is_past_end = |place: &[u8]| {
        let last = hotkeep.last();
        has_count && last.is_some_and(|last| is_farther(place, last))
    };
    let mut pairs = hotkeep.windows(2);
    pairs.all(|pair| is_farther(&pair[1], &pair[0]))
        && valkey
            .iter()
            .all(|place| hotkeep.contains(place) || is_past_end(place))
}

fn split_places(reply: &[u8]) -> Option<Vec<Vec<u8>>> {
    let count = reply.strip_prefix(b"*")?.split(|byte| *byte == b'\r');
    let count = str::from_utf8(count.into_iter().next()?).ok()?;
    split_replies(reply, count.parse().ok()?)
}

fn read_distance(place: &[u8]) -> Option<f64> {
    let (_, texts) = split_texts(place);
    str::from_utf8(texts.get(1)?).ok()?.parse().ok()
}

const fn other_name(command: &'static str) -> KnownDifference {
    KnownDifference {
        command,
        reason: "hotkeep shows other bytes for a missing member whose name is not UTF-8",
        is_expected: |_, valkey, hotkeep| {
            valkey.starts_with(b"-ERR member ")
                && String::from_utf8_lossy(valkey).as_bytes() == hotkeep
        },
    }
}

const fn any_order(command: &'static str) -> KnownDifference {
    KnownDifference {
        command,
        reason: "the order is not fixed, everything else must be the same",
        is_expected: |_, valkey, hotkeep| is_same_sorted(valkey, hotkeep, 1),
    }
}

const fn any_choice(command: &'static str) -> KnownDifference {
    KnownDifference {
        command,
        reason: "the choice is random, form and length must be the same and each part must exist",
        is_expected: |words, valkey, hotkeep| {
            let (form, texts) = split_texts(hotkeep);
            let mut items: Vec<_> = texts.chunks(parts_of_choice(words)).collect();
            let count = items.len();
            items.sort();
            items.dedup();
            let may_repeat = words.get(2).is_some_and(|count| count.starts_with(b"-"));
            split_texts(valkey).0 == form && (may_repeat || items.len() == count)
        },
    }
}

fn parts_of_choice(words: &[Vec<u8>]) -> usize {
    if words.len() == 4 { 2 } else { 1 }
}

fn check_choice(
    input: &mut BufReader<TcpStream>,
    words: &[Vec<u8>],
    reply: &[u8],
) -> io::Result<()> {
    let (_, chosen) = split_texts(reply);
    if chosen.is_empty() {
        return Ok(());
    }
    let parts = parts_of_choice(words);
    let all: Vec<&[u8]> = match words.get(1) {
        None => vec![b"KEYS", b"*"],
        Some(key) if is_one_of(words, &["SRANDMEMBER"]) => vec![b"SMEMBERS", key],
        Some(key) if is_one_of(words, &["ZRANDMEMBER"]) => {
            let mut all = vec![b"ZRANGE", &key[..], b"0", b"-1"];
            all.extend((parts == 2).then_some(b"WITHSCORES".as_slice()));
            all
        }
        Some(key) if parts == 1 => vec![b"HKEYS", key],
        Some(key) => vec![b"HGETALL", key],
    };
    let all: Vec<_> = all.into_iter().map(<[u8]>::to_vec).collect();
    input.get_mut().write_all(&request(&all))?;
    let mut reply = Vec::new();
    read_reply(input, &mut reply)?;
    let (_, all) = split_texts(&reply);
    let exists = |item| all.chunks(parts).any(|other| other == item);
    if chosen.chunks(parts).all(exists) {
        Ok(())
    } else {
        Err(io::Error::other("a part of it does not exist"))
    }
}

const fn rounded_sum(command: &'static str) -> KnownDifference {
    KnownDifference {
        command,
        reason: "Valkey rounds to 64 bits, the sequence ends when it is not the exact sum",
        is_expected: |_, valkey, hotkeep| is_rounded(valkey, hotkeep, read_sum(hotkeep)),
    }
}

fn is_rounded(valkey: &[u8], hotkeep: &[u8], sum: Option<i128>) -> bool {
    let numbers = read_sum(valkey).zip(read_sum(hotkeep)).zip(sum);
    numbers.is_some_and(|((valkey, hotkeep), sum)| {
        valkey.abs_diff(hotkeep) <= (sum.unsigned_abs() >> 63) + 2
    })
}

fn read_sum(reply: &[u8]) -> Option<i128> {
    let (_, texts) = split_texts(reply);
    let text = str::from_utf8(texts.first()?).ok()?.trim_end();
    let text = text.trim_start_matches(',');
    let (whole, part) = text.split_once('.').unwrap_or((text, ""));
    format!("{whole}{part:0<17}").parse().ok()
}

fn parts_of_item(words: &[Vec<u8>]) -> usize {
    let no_scores = is_one_of(words, &["ZSCAN"]) && has_word(words, b"NOSCORES");
    if is_one_of(words, &["SCAN", "SSCAN", "PHPATHSCAN"])
        || has_word(words, b"NOVALUES")
        || no_scores
    {
        1
    } else {
        2
    }
}

fn split_scan(words: &[Vec<u8>], reply: &[u8]) -> Option<(Vec<u8>, Vec<Vec<u8>>)> {
    let parts = split_replies(reply, 2)?;
    let cursor = parts[0].split(|byte| *byte == b'\n').nth(1)?;
    let (_, mut items) = sort_fields(&parts[1], parts_of_item(words))?;
    items.dedup();
    Some((cursor.strip_suffix(b"\r")?.to_vec(), items))
}

const fn other_order(command: &'static str) -> KnownDifference {
    KnownDifference {
        command,
        reason: "order and cursors are not fixed, inside MULTI only complete replies are compared",
        is_expected: is_same_scan,
    }
}

fn cursor_place(words: &[Vec<u8>]) -> usize {
    match words[0].len() {
        4 => 1,
        6 => 3,
        _ => 2,
    }
}

fn is_same_items(words: &[Vec<u8>], valkey: &[Vec<u8>], hotkeep: &[Vec<u8>]) -> bool {
    valkey == hotkeep
        || is_one_of(words, &["ZSCAN"])
            && valkey.len() == hotkeep.len()
            && valkey.iter().zip(hotkeep).all(is_same_member)
}

fn is_same_member((valkey, hotkeep): (&Vec<u8>, &Vec<u8>)) -> bool {
    let [valkey, hotkeep] = [valkey, hotkeep].map(|item| {
        let (_, texts) = split_texts(item);
        let score: Option<f64> = str::from_utf8(texts.get(1)?).ok()?.parse().ok();
        Some((texts[0].clone(), score?))
    });
    valkey.is_some() && valkey == hotkeep
}

fn is_same_scan(words: &[Vec<u8>], valkey: &[u8], hotkeep: &[u8]) -> bool {
    let scans = split_scan(words, valkey).zip(split_scan(words, hotkeep));
    scans.is_some_and(|(valkey, hotkeep)| {
        valkey.0 != b"0" || hotkeep.0 != b"0" || is_same_items(words, &valkey.1, &hotkeep.1)
    })
}

fn walk(
    input: &mut BufReader<TcpStream>,
    words: &[Vec<u8>],
    reply: &mut Vec<u8>,
) -> io::Result<()> {
    let mut words = words.to_vec();
    let mut found = Vec::new();
    for _ in 0..MOST_IN_WALK {
        let Some((cursor, items)) = split_scan(&words, reply) else {
            return Ok(());
        };
        found.extend(items);
        if cursor == b"0" {
            found.sort();
            found.dedup();
            let count = found.len() * parts_of_item(&words);
            *reply = format!("*2\r\n$1\r\n0\r\n*{count}\r\n").into_bytes();
            reply.extend(found.concat());
            return Ok(());
        }
        let place = cursor_place(&words);
        words[place] = cursor;
        input.get_mut().write_all(&request(&words))?;
        reply.clear();
        read_reply(input, reply)?;
    }
    Err(io::Error::other("the walk does not end"))
}

fn request(words: &[Vec<u8>]) -> Vec<u8> {
    let mut request = format!("*{}\r\n", words.len()).into_bytes();
    for word in words {
        request.extend(format!("${}\r\n", word.len()).into_bytes());
        request.extend(word);
        request.extend(b"\r\n");
    }
    request
}

fn any_case(random: &mut Random, word: &[u8]) -> Vec<u8> {
    let mut word = word.to_vec();
    match random.below(4) {
        0 => word.make_ascii_lowercase(),
        1 => {
            for byte in &mut word {
                if random.below(2) == 0 {
                    byte.make_ascii_lowercase();
                }
            }
        }
        _ => {}
    }
    word
}

fn any_score(random: &mut Random) -> Vec<u8> {
    let kind = random.below(32);
    let bits = random.0;
    let score = match kind {
        0..4 => format!("{:e}", f64::from_bits(bits)),
        4..8 => {
            let digits = bits % 10u64.pow(1 + random.below(18) as u32);
            let sign = random.pick(&["", "-"]);
            format!("{sign}{digits}e{}", random.below(50) as i32 - 30)
        }
        8 => random.pick(&WRONG_SCORES).to_string(),
        _ => random.pick(&SCORES).to_string(),
    };
    score.into_bytes()
}

fn any_limit(random: &mut Random, widest: &[u8]) -> Vec<u8> {
    let mut limit = match random.below(2) {
        0 => widest.to_vec(),
        _ => any_score(random),
    };
    if random.below(3) == 0 {
        limit.insert(0, b'(');
    }
    limit
}

fn any_text(random: &mut Random, bytes: &[u8], longest: usize) -> Vec<u8> {
    let length = random.below(longest + 1);
    (0..length).map(|_| random.pick(bytes)).collect()
}

fn any_key(random: &mut Random, name: &[u8]) -> Vec<u8> {
    let usual = match name.first() {
        Some(b'H') => &[HASH_KEY, HASH_KEY, KEYS[0], KEYS[1]],
        Some(b'L' | b'R') => &KEYS[2..4],
        Some(b'S') => &KEYS[4..6],
        Some(b'Z') => &KEYS[6..8],
        Some(b'B') if name.starts_with(b"BL") || name.starts_with(b"BR") => &KEYS[2..4],
        Some(b'B') if name.starts_with(b"BZ") => &KEYS[6..8],
        _ => &KEYS,
    };
    let keys = random.pick(&[usual, &KEYS]);
    random.pick(keys).to_vec()
}

fn any_unique_time(random: &mut Random) -> usize {
    let time = 100_000 + random.below(1_000_000_000);
    time - time % 1000 / 500 * 500
}

fn add_option(random: &mut Random, options: &[&[u8]], words: &mut Vec<Vec<u8>>) {
    let option = random.pick(options);
    words.push(any_case(random, option));
    let values: &[&[u8]] = match option {
        b"EX" | b"PX" => &TIMES,
        b"EXAT" | b"PXAT" => &END_TIMES,
        b"IFEQ" | b"IFNE" => &TEXTS,
        b"BYINT" => &CHANGES,
        b"BYFLOAT" => &STEPS,
        b"LBOUND" | b"UBOUND" | b"MINMATCHLEN" => &POSITIONS,
        _ => return,
    };
    words.push(random.pick(values).to_vec());
}

fn add_conditions(random: &mut Random, key: &[u8], words: &mut Vec<Vec<u8>>) {
    for _ in 0..random.pick(&[1, 1, 2, 3]) {
        let condition = random.pick(&CONDITIONS);
        words.push(any_case(random, condition));
        let other = random.pick(&KEYS);
        words.push(random.pick(&[key, other]).to_vec());
        if condition.starts_with(b"IF") {
            let texts = random.pick(&[&TEXTS[..], &FEW_TEXTS]);
            words.push(random.pick(texts).to_vec());
        }
    }
}

fn is_inland(words: &[Vec<u8>]) -> bool {
    words.iter().any(|word| word == INLAND_KEY)
}

fn any_place(random: &mut Random, words: &[Vec<u8>]) -> [Vec<u8>; 2] {
    let places = match random.below(24) {
        0 => &WRONG_PLACES[..],
        _ if is_inland(words) => &INLAND_PLACES,
        _ => &WORLD_PLACES,
    };
    random.pick(places).map(<[u8]>::to_vec)
}

fn add_shape(random: &mut Random, words: &mut Vec<Vec<u8>>) {
    let name = random.pick(&[b"BYRADIUS".as_slice(), b"BYRADIUS", b"BYBOX", b"BYPOLYGON"]);
    if name == b"BYPOLYGON" {
        if random.below(8) > 0 {
            words.truncate(if words[0].len() == 9 { 2 } else { 3 });
        }
        words.push(any_case(random, name));
        let corners = random
            .pick(&POLYGONS[usize::from(is_inland(words))..])
            .split(' ')
            .map(Vec::from);
        words.extend(corners);
        return;
    }
    words.push(any_case(random, name));
    if name == b"BYBOX" {
        words.push(any_size(random, words));
    }
    add_radius(random, words);
}

fn any_size(random: &mut Random, words: &[Vec<u8>]) -> Vec<u8> {
    let least = if is_inland(words) { 0 } else { 2 };
    random.pick(&SIZES[least..]).to_vec()
}

fn add_radius(random: &mut Random, words: &mut Vec<Vec<u8>>) {
    words.push(any_size(random, words));
    words.push(random.pick(&UNITS).to_vec());
}

fn is_store(words: &[Vec<u8>]) -> bool {
    is_one_of(words, &["GEOSEARCHSTORE"])
        || has_word(words, b"STORE")
        || has_word(words, b"STOREDIST")
}

fn fix_search(words: &mut Vec<Vec<u8>>) {
    if is_store(words) {
        for place in 1..words.len() {
            if words[place - 1].eq_ignore_ascii_case(b"COUNT")
                && [b"1".as_slice(), b"2", b"3"].contains(&&words[place][..])
            {
                words[place] = b"100".to_vec();
            }
        }
    } else if [b"ASC".as_slice(), b"DESC", b"COUNT"]
        .iter()
        .any(|option| has_word(words, option))
    {
        words.push(b"WITHDIST".to_vec());
    }
}

fn add_bit_fields(random: &mut Random, words: &mut Vec<Vec<u8>>) {
    let mut has_limits = false;
    for _ in 0..1 + random.below(4) {
        let name = random.pick(&[b"GET".as_slice(), b"SET", b"INCRBY", b"OVERFLOW"]);
        words.push(any_case(random, name));
        if name == b"OVERFLOW" {
            let kind = random.pick(&[
                b"WRAP".as_slice(),
                b"WRAP",
                b"WRAP",
                b"SAT",
                b"SAT",
                b"SAT",
                b"FAIL",
                b"FAIL",
                b"FAIL",
                b"text",
            ]);
            has_limits = kind == b"SAT";
            words.push(any_case(random, kind));
            continue;
        }
        words.push(random.pick(&BIT_KINDS).to_vec());
        let places = random.pick(&[&BIT_PLACES[..], &COUNTED_BIT_PLACES]);
        words.push(random.pick(places).to_vec());
        if name != b"GET" {
            let changes = random.pick(&[&BIT_CHANGES[..], &CHANGES]);
            let change = random.pick(changes);
            let is_left_out = name == b"SET" && has_limits && change.starts_with(b"-9223");
            words.push(if is_left_out { b"-1" } else { change }.to_vec());
        }
    }
}

fn any_words(random: &mut Random) -> Vec<Vec<u8>> {
    any_words_of(random, &COMMANDS)
}

fn any_words_of(
    random: &mut Random,
    commands: &[(usize, &'static [u8], &[Argument])],
) -> Vec<Vec<u8>> {
    let mut place = random.below(commands.iter().map(|command| command.0).sum());
    let mut commands = commands.iter();
    let (name, arguments) = loop {
        let (weight, name, arguments) = commands.next().expect("the place is below the sum");
        if place < *weight {
            break (name, arguments);
        }
        place -= weight;
    };
    let mut words = vec![any_case(random, name)];
    for argument in *arguments {
        match argument {
            Any(options) => {
                for option in *options {
                    if random.below(2) == 0 {
                        words.push(any_case(random, option));
                    }
                }
            }
            BitFields => add_bit_fields(random, &mut words),
            Center => {
                if random.below(2) == 0 {
                    words.push(any_case(random, b"FROMMEMBER"));
                    words.push(random.pick(&FIELDS).to_vec());
                } else {
                    words.push(any_case(random, b"FROMLONLAT"));
                    words.extend(any_place(random, &words));
                }
            }
            Change => words.push(random.pick(&CHANGES).to_vec()),
            Conditions => add_conditions(random, KEYS[0], &mut words),
            CopyOptions => {
                if random.below(4) == 0 {
                    words.push(any_case(random, b"DB"));
                    let databases = random.pick(&[&DATABASES[..], &USED_DATABASES]);
                    words.push(random.pick(databases).to_vec());
                }
                if random.below(2) == 0 {
                    words.push(any_case(random, b"REPLACE"));
                }
            }
            Count => words.push(random.pick(&COUNTS).to_vec()),
            Counted => {
                let count = 1 + random.below(3);
                words.push(match random.below(16) {
                    0 => random.pick(&POSITIONS).to_vec(),
                    _ => count.to_string().into_bytes(),
                });
                for _ in 0..count {
                    words.push(any_key(random, name));
                }
            }
            CountedFields | CountedFieldPairs | CountedPairs => {
                let count = 1 + random.below(3);
                words.push(match random.below(16) {
                    0 => random.pick(&POSITIONS).to_vec(),
                    _ => count.to_string().into_bytes(),
                });
                for _ in 0..count {
                    if let CountedPairs = argument {
                        words.push(any_key(random, name));
                        words.push(random.pick(&TEXTS).to_vec());
                    } else {
                        words.push(random.pick(&FIELDS).to_vec());
                        if let CountedFieldPairs = argument {
                            words.push(random.pick(&TEXTS).to_vec());
                        }
                    }
                }
            }
            CountedIds => {
                words.push(any_case(random, b"IDS"));
                let count = 1 + random.below(3);
                words.push(match random.below(16) {
                    0 => random.pick(&POSITIONS).to_vec(),
                    _ => count.to_string().into_bytes(),
                });
                for _ in 0..count {
                    words.push(random.pick(&EXACT_IDS).to_vec());
                }
            }
            Cursor => words.push(random.pick(&CURSORS).to_vec()),
            Database => words.push(random.pick(&DATABASES).to_vec()),
            Field => words.push(random.pick(&FIELDS).to_vec()),
            FieldOptions => {
                let groups = [&KEY_CONDITIONS[..], &FIELD_CONDITIONS, &FIELD_TIMES];
                for options in groups {
                    if random.below(3) == 0 {
                        add_option(random, options, &mut words);
                    }
                }
            }
            Fields => {
                for _ in 0..1 + random.below(4) {
                    words.push(random.pick(&FIELDS).to_vec());
                }
            }
            FoundOptions => {
                let extras = [
                    b"ASC".as_slice(),
                    b"DESC",
                    b"WITHCOORD",
                    b"WITHHASH",
                    b"WITHDIST",
                ];
                let is_store =
                    matches!(arguments.last(), Some(One(_) | Key)) || *name == b"GEOSEARCHSTORE";
                let extras = if is_store && random.below(8) > 0 {
                    &extras[..2]
                } else {
                    &extras
                };
                for option in extras {
                    if random.below(3) == 0 {
                        words.push(any_case(random, option));
                    }
                }
                if random.below(3) == 0 {
                    words.push(any_case(random, b"COUNT"));
                    words.push(random.pick(&FOUND_COUNTS).to_vec());
                }
                if random.below(8) == 0 {
                    words.push(any_case(random, b"ANY"));
                }
            }
            GeoPlace => words.extend(any_place(random, &words)),
            GetOptions => {
                for _ in 0..random.pick(&[0, 1, 1, 1, 1, 2]) {
                    let options = [b"EX".as_slice(), b"PX", b"EXAT", b"PXAT", b"PERSIST"];
                    let option = random.pick(&options);
                    words.push(any_case(random, option));
                    match option {
                        b"EX" | b"PX" => words.push(random.pick(&TIMES).to_vec()),
                        b"PERSIST" => {}
                        _ => words.push(random.pick(&END_TIMES).to_vec()),
                    }
                }
            }
            Key => words.push(any_key(random, name)),
            Keys => {
                for _ in 0..1 + random.below(4) {
                    words.push(any_key(random, name));
                }
            }
            Least => words.push(any_limit(random, b"-inf")),
            Limit => {
                if random.below(3) == 0 {
                    words.push(any_case(random, b"LIMIT"));
                    words.push(random.pick(&POSITIONS).to_vec());
                    words.push(random.pick(&POSITIONS).to_vec());
                }
            }
            Most => words.push(any_limit(random, b"+inf")),
            NamePairs => {
                for _ in 0..1 + random.below(8) {
                    words.push(any_text(random, NAME_BYTES, 3));
                    words.push(random.pick(&TEXTS).to_vec());
                }
            }
            NamedPlaces => {
                for _ in 0..1 + random.below(4) {
                    words.extend(any_place(random, &words));
                    words.push(random.pick(&FIELDS).to_vec());
                }
            }
            Numbers => {
                for _ in 0..1 + random.below(4) {
                    words.push(random.pick(&NUMBERS).to_vec());
                }
            }
            One([SAME_SCORE_KEY]) => words.push(SAME_SCORE_KEY.to_vec()),
            One(choices) => {
                let choice = random.pick(choices);
                words.push(any_case(random, choice));
            }
            Options => {
                for _ in 0..1 + random.below(3) {
                    add_option(random, &OPTIONS, &mut words);
                }
            }
            Pairs => {
                for _ in 0..1 + random.below(4) {
                    words.push(random.pick(&FIELDS).to_vec());
                    words.push(random.pick(&TEXTS).to_vec());
                }
                if random.below(16) == 0 {
                    words.pop();
                }
            }
            Pattern => words.push(any_text(random, PATTERN_BYTES, 6)),
            PlaceOptions => {
                for option in [b"RANK".as_slice(), b"COUNT", b"MAXLEN"] {
                    if random.below(3) == 0 {
                        words.push(any_case(random, option));
                        words.push(random.pick(&POSITIONS).to_vec());
                    }
                }
            }
            Position => words.push(random.pick(&POSITIONS).to_vec()),
            Protocol => words.push(random.pick(&PROTOCOLS).to_vec()),
            Radius => add_radius(random, &mut words),
            ReadCount => {
                if random.below(2) == 0 {
                    words.push(any_case(random, b"COUNT"));
                    words.push(random.pick(&NUMBERS).to_vec());
                }
            }
            ScanOptions => {
                for _ in 0..random.below(4) {
                    let (option, value) = match random.below(7) {
                        0 => (
                            b"COUNT".as_slice(),
                            Some(random.pick(&SCAN_COUNTS).to_vec()),
                        ),
                        1 => (b"TYPE".as_slice(), Some(random.pick(&KINDS).to_vec())),
                        2 => (b"NOVALUES".as_slice(), None),
                        3 => (b"NOSCORES".as_slice(), None),
                        _ => (
                            b"MATCH".as_slice(),
                            Some(any_text(random, PATTERN_BYTES, 6)),
                        ),
                    };
                    words.push(any_case(random, option));
                    words.extend(value);
                }
            }
            Score => words.push(any_score(random)),
            ScoredFields | ScoredTexts => {
                for _ in 0..1 + random.below(4) {
                    words.push(any_score(random));
                    words.push(match argument {
                        ScoredFields => random.pick(&FIELDS).to_vec(),
                        _ => random.pick(&TEXTS).to_vec(),
                    });
                }
            }
            SetName => {
                words.push(any_case(random, b"SETNAME"));
                words.push(random.pick(&NAMES).to_vec());
            }
            Several(options) => {
                for _ in 0..random.below(5) {
                    add_option(random, options, &mut words);
                }
            }
            Shape => add_shape(random, &mut words),
            SomeIds => {
                for _ in 0..1 + random.below(3) {
                    words.push(random.pick(&EXACT_IDS).to_vec());
                }
            }
            SortOptions => {
                for _ in 0..random.below(5) {
                    let option = random.pick(&SORT_OPTIONS);
                    words.push(any_case(random, option));
                    match option {
                        b"LIMIT" => {
                            words.push(random.pick(&POSITIONS).to_vec());
                            words.push(random.pick(&POSITIONS).to_vec());
                        }
                        b"BY" | b"GET" => words.push(random.pick(&PATTERNS).to_vec()),
                        b"STORE" => {
                            let key = any_key(random, name);
                            words.push(random.pick(&[&key[..], LIST_KEY]).to_vec());
                        }
                        _ => {}
                    }
                }
            }
            Subcommand => words.push(random.pick(&SUBCOMMANDS).to_vec()),
            Text => words.push(random.pick(&TEXTS).to_vec()),
            Texts => {
                for _ in 0..1 + random.below(4) {
                    words.push(random.pick(&TEXTS).to_vec());
                }
            }
            Time => words.push(random.pick(&TIMES).to_vec()),
            Trim => {
                let (option, limits) =
                    random.pick(&[(b"MAXLEN", &NUMBERS[..]), (b"MINID ", &EXACT_IDS)]);
                words.push(any_case(random, option.trim_ascii_end()));
                if random.below(2) == 0 {
                    words.push(b"=".to_vec());
                }
                words.push(random.pick(limits).to_vec());
            }
            UniqueTime => words.push(match random.below(8) {
                0 => random.pick(&WRONG_TIMES).to_vec(),
                _ => any_unique_time(random).to_string().into_bytes(),
            }),
            User => words.push(random.pick(&USERS).to_vec()),
            Word => words.push(any_text(random, b"aAb", 100)),
            Weights => {
                if random.below(3) == 0 {
                    let keys = words[1..].iter().rev();
                    let keys = keys.take_while(|word| KEYS.contains(&&word[..])).count();
                    words.push(any_case(random, b"WEIGHTS"));
                    for _ in 0..keys {
                        words.push(any_score(random));
                    }
                }
                if random.below(3) == 0 {
                    words.push(any_case(random, b"AGGREGATE"));
                    let sum = random.pick(&SUMS);
                    words.push(any_case(random, sum));
                }
            }
        }
    }
    match random.below(16) {
        _ if is_long_waiting(&words) => {}
        0 => words.truncate(1 + random.below(words.len())),
        1 => {
            for _ in 0..1 + random.below(2) {
                words.push(random.pick(&TEXTS).to_vec());
            }
            if is_waiting(&words) {
                words.push(b"0.01".to_vec());
            }
        }
        _ => {}
    }
    if *name == b"ZADD" && words.get(1).is_some_and(|key| key == SAME_SCORE_KEY) {
        words.truncate(6);
    }
    if *name == b"SORT" && words.len() > 2 && words[1] != LIST_KEY {
        let store = words
            .iter()
            .position(|word| word.eq_ignore_ascii_case(b"STORE"));
        if has_word(&words, b"ALPHA") && has_word(&words, b"BY") {
            words.truncate(store.unwrap_or(words.len()));
        }
    }
    if name.starts_with(b"GEOSEARCH") || name.starts_with(b"GEORADIUS") {
        fix_search(&mut words);
    }
    // Without ABSTTL this would be a life of one millisecond.
    if *name == b"RESTORE" && !has_word(&words, b"ABSTTL") {
        for word in words.iter_mut().skip(2).take(1) {
            if word == b"1" {
                *word = b"0".to_vec();
            }
        }
    }
    if *name == b"SPOP" && words.len() == 2 {
        words.pop();
    }
    if is_choice(&words) && words.len() > 2 && !RANDOM_COUNTS.contains(&&*words[2]) {
        words.truncate(2);
    }
    words
}

fn is_stream_read(words: &[Vec<u8>]) -> bool {
    is_one_of(words, &["XREAD", "XREADGROUP"])
}

fn is_waiting(words: &[Vec<u8>]) -> bool {
    let names = ["BLPOP", "BRPOP", "BLMOVE", "BRPOPLPUSH", "BLMPOP"];
    is_one_of(words, &names)
        || is_one_of(words, &["BZPOPMIN", "BZPOPMAX", "BZMPOP"])
        || is_stream_read(words) && has_word(words, b"BLOCK")
}

fn is_long_waiting(words: &[Vec<u8>]) -> bool {
    is_waiting(words) && LONG_TIMEOUTS.iter().any(|time| has_word(words, time))
}

fn any_waking_commands(
    random: &mut Random,
    commands: &[(usize, &'static [u8], &[Argument])],
) -> VecDeque<Vec<Vec<u8>>> {
    let count = 1 + random.below(4);
    let mut commands: VecDeque<_> = (0..count).map(|_| any_words_of(random, commands)).collect();
    if random.below(2) == 0 {
        commands.push_front(vec![b"MULTI".to_vec()]);
        commands.push_back(vec![b"EXEC".to_vec()]);
    }
    commands
}

fn any_hash_commands(random: &mut Random) -> VecDeque<Vec<Vec<u8>>> {
    let time = (100_000 + random.below(1_000_000_000)).to_string();
    let mut set = vec![b"HSET".as_slice(), HASH_KEY];
    set.extend(FIELDS.into_iter().flat_map(|field| [field, b"1"]));
    let mut expire = vec![b"HEXPIRE", HASH_KEY, time.as_bytes(), b"FIELDS", b"3"];
    expire.extend(&FIELDS[random.below(3)..][..3]);
    let commands = [set, expire].map(|words| words.into_iter().map(<[u8]>::to_vec).collect());
    let mut commands = VecDeque::from(commands);
    while commands.len() < 6 {
        let words = any_words(random);
        if words[0].to_ascii_uppercase().starts_with(b"H") {
            commands.push_back(words);
        }
    }
    commands
}

fn any_stream_commands(random: &mut Random) -> VecDeque<Vec<Vec<u8>>> {
    let start: [&[&[u8]]; 4] = [
        &[b"XADD", STREAM_KEY, b"1-*", b"a", b"1"],
        &[b"XADD", STREAM_KEY, b"2-*", b"a", b"2", b"b", b""],
        &[b"XGROUP", b"CREATE", STREAM_KEY, b"1", b"0"],
        &[
            b"XREADGROUP",
            b"GROUP",
            b"1",
            b"2",
            b"STREAMS",
            STREAM_KEY,
            b">",
        ],
    ];
    let start = start.map(|words| words.iter().map(|word| word.to_vec()).collect());
    let mut commands = VecDeque::from(start);
    commands.extend((0..8).map(|_| any_words_of(random, STREAM_COMMANDS)));
    maybe_in_multi(random, commands)
}

fn any_path_commands(random: &mut Random) -> VecDeque<Vec<Vec<u8>>> {
    let commands = (0..8)
        .map(|_| any_words_of(random, PATH_COMMANDS))
        .collect();
    maybe_in_multi(random, commands)
}

fn is_script_key(word: &[u8]) -> bool {
    KEYS.contains(&word) || SCRIPT_KEYS.contains(&word)
}

fn has_any_order(words: &[Vec<u8>]) -> bool {
    let mut known = KNOWN_DIFFERENCES.iter();
    is_one_of(words, &["LCS"]) || known.any(|known| is_one_of(words, &[known.command]))
}

fn misses_places(words: &[Vec<u8>]) -> bool {
    let name = words[0].to_ascii_uppercase();
    name == b"GEOSEARCH" || name.starts_with(b"GEORADIUS")
}

fn is_refused_subcommand(words: &[Vec<u8>]) -> bool {
    is_one_of(words, &["ACL", "CLIENT"]) && !has_word(words, b"SETNAME")
}

fn any_called_words(random: &mut Random) -> Vec<Vec<u8>> {
    loop {
        let words = any_words(random);
        let is_left_out = is_float_step(&words)
            || is_refused_subcommand(&words)
            || is_one_of(&words, &["INFO", "PFADD", "PFMERGE"]);
        if !is_left_out {
            return words;
        }
    }
}

impl Script {
    fn any(random: &mut Random) -> Script {
        let mut script = Script {
            text: "local r = {} ".into(),
            keys: Vec::new(),
            values: Vec::new(),
        };
        for _ in 0..1 + random.below(3) {
            let mut parts = random.pick(&SCRIPT_STATEMENTS).split("CALL");
            script.text.extend(parts.next());
            for part in parts {
                let call = script.any_call(random);
                script.text.push_str(&call);
                script.text.push_str(part);
            }
        }
        script.text.push_str(random.pick(&SCRIPT_ENDS));
        script
    }

    fn any_call(&mut self, random: &mut Random) -> String {
        let words = any_called_words(random);
        let mut call = format!("('{}'", words[0].escape_ascii());
        for word in &words[1..] {
            let (name, words) = if is_script_key(word) {
                ("KEYS", &mut self.keys)
            } else {
                ("ARGV", &mut self.values)
            };
            words.push(word.clone());
            call.push_str(&format!(", {name}[{}]", words.len()));
        }
        if misses_places(&words) {
            format!("type(redis.pcall{call}))")
        } else if has_any_order(&words) {
            format!("shape(redis.pcall{call}))")
        } else {
            format!("{}{call})", random.pick(&SCRIPT_CALLS))
        }
    }

    fn evaluated(&self, random: &mut Random) -> Vec<u8> {
        let start = random.pick(&SCRIPT_STARTS);
        format!("{start}{HELPERS}{}", self.text).into_bytes()
    }

    fn library(&self, random: &mut Random, function: &str) -> Vec<u8> {
        let library = random.pick(&LIBRARIES);
        let start = random.pick(&["", "redis.setresp(3) "]);
        let text = &self.text;
        let callback = format!("function(KEYS, ARGV) {start}{HELPERS}{text} end");
        let register = match random.pick(&FUNCTION_FLAGS) {
            "" => format!("('{function}', {callback})"),
            flags => {
                format!(
                    "{{function_name = '{function}', flags = {{{flags}}}, callback = {callback}}}"
                )
            }
        };
        format!("#!lua name={library}\nredis.register_function{register}").into_bytes()
    }

    fn call(&self, random: &mut Random, name: &[u8], script: &[u8]) -> Vec<Vec<u8>> {
        let count = match random.below(16) {
            0 => random.pick(&POSITIONS).to_vec(),
            _ => self.keys.len().to_string().into_bytes(),
        };
        let mut words = vec![any_case(random, name), script.to_vec(), count];
        words.extend(self.keys.iter().chain(&self.values).cloned());
        words
    }
}

fn any_script_calls(random: &mut Random) -> Vec<Vec<Vec<u8>>> {
    let script = Script::any(random);
    let to_words = |words: &[&[u8]]| words.iter().map(|word| word.to_vec()).collect();
    match random.below(4) {
        0 | 1 => {
            let text = script.evaluated(random);
            let name = random.pick(&[b"EVAL".as_slice(), b"EVAL", b"EVAL", b"EVAL_RO"]);
            vec![script.call(random, name, &text)]
        }
        2 => {
            let load = to_words(&[b"SCRIPT", b"LOAD", &script.evaluated(random)]);
            let name = random.pick(&[b"EVALSHA".as_slice(), b"EVALSHA", b"EVALSHA_RO"]);
            vec![load, script.call(random, name, b"hash")]
        }
        _ => {
            let function = random.pick(&FUNCTIONS);
            let library = script.library(random, function);
            let load = if random.below(4) == 0 {
                to_words(&[b"FUNCTION", b"LOAD", &library])
            } else {
                to_words(&[b"FUNCTION", b"LOAD", b"REPLACE", &library])
            };
            let name = random.pick(&[b"FCALL".as_slice(), b"FCALL", b"FCALL_RO"]);
            vec![load, script.call(random, name, function.as_bytes())]
        }
    }
}

fn any_script_commands(random: &mut Random) -> VecDeque<Vec<Vec<u8>>> {
    let mut commands = VecDeque::new();
    for _ in 0..1 + random.below(3) {
        if random.below(4) == 0 {
            commands.push_back(any_words_of(random, SCRIPT_COMMANDS));
        } else {
            commands.extend(any_script_calls(random));
        }
    }
    maybe_in_multi(random, commands)
}

fn any_dump_commands(random: &mut Random) -> VecDeque<Vec<Vec<u8>>> {
    let restore = any_words_of(random, RESTORE_COMMANDS);
    let mut reads = Vec::new();
    if let Some(key) = restore.get(1) {
        reads.push(vec![b"TYPE".to_vec(), key.clone()]);
        let read: &[&[u8]] = random.pick(&[
            &[b"GET"],
            &[b"HGETALL"],
            &[b"SMEMBERS"],
            &[b"LRANGE", b"0", b"-1"],
            &[b"ZRANGE", b"0", b"-1"],
            &[b"XINFO", b"STREAM", b"FULL"],
            &[b"XINFO", b"GROUPS"],
        ]);
        let mut read: Vec<_> = read.iter().map(|word| word.to_vec()).collect();
        read.insert(if read[0] == b"XINFO" { 2 } else { 1 }, key.clone());
        reads.push(read);
    }
    let write = any_words_of(random, DUMPED_COMMANDS);
    let dump = match write.get(1) {
        Some(key) if random.below(4) > 0 => vec![b"DUMP".to_vec(), key.clone()],
        _ => any_words_of(random, DUMP_COMMANDS),
    };
    let mut commands = VecDeque::from([write, dump, restore]);
    commands.extend(reads);
    commands
}

fn maybe_in_multi(
    random: &mut Random,
    mut commands: VecDeque<Vec<Vec<u8>>>,
) -> VecDeque<Vec<Vec<u8>>> {
    if random.below(4) == 0 {
        commands.push_front(vec![b"MULTI".to_vec()]);
        commands.push_back(vec![b"EXEC".to_vec()]);
    }
    commands
}

fn any_commands(random: &mut Random) -> VecDeque<Vec<Vec<u8>>> {
    match random.below(16) {
        0 | 1 => {}
        2 => return any_hash_commands(random),
        3 => return any_stream_commands(random),
        4 => return any_path_commands(random),
        5 => return any_dump_commands(random),
        6 => return any_script_commands(random),
        _ => return [any_words(random)].into(),
    }
    let mut commands = VecDeque::new();
    if random.below(2) == 0 {
        let mut watch = vec![any_case(random, b"WATCH")];
        for _ in 0..1 + random.below(3) {
            let key = random.pick(&KEYS);
            watch.push(
                random
                    .pick(&[
                        key,
                        key,
                        key,
                        SAME_SCORE_KEY,
                        LIST_KEY,
                        HASH_KEY,
                        WORLD_KEY,
                        b"1",
                    ])
                    .to_vec(),
            );
        }
        commands.push_back(watch);
        if random.below(4) == 0 {
            commands.push_back(any_words(random));
        }
    }
    commands.push_back(vec![any_case(random, b"MULTI")]);
    for _ in 0..random.below(7) {
        commands.push_back(any_words(random));
    }
    let last = random.pick(&[b"EXEC".as_slice(), b"EXEC", b"EXEC", b"EXEC", b"DISCARD"]);
    let mut end = vec![any_case(random, last)];
    if last == b"EXEC" && random.below(2) == 0 {
        let key = random.pick(&KEYS);
        if random.below(2) == 0 {
            let set = [b"SET".as_slice(), key, random.pick(&FEW_TEXTS)];
            commands.push_front(set.map(<[u8]>::to_vec).to_vec());
        }
        add_conditions(random, key, &mut end);
    }
    commands.push_back(end);
    commands
}

fn any_steps(random: &mut Random) -> Vec<Step> {
    let mut steps = Vec::new();
    for connection in [1, 2, WAITER, SUBSCRIBER] {
        if random.below(2) == 0 {
            steps.push(Step {
                connection,
                with_last: false,
                words: vec![b"HELLO".to_vec(), b"3".to_vec()],
            });
        }
    }
    let mut waiting = [const { VecDeque::new() }; CONNECTIONS];
    let mut together = false;
    let mut connection = 0;
    for _ in 0..LENGTH {
        let start = match random.below(40) {
            0 => Some((WAITER, &WAITING_COMMANDS[..])),
            1..4 => Some((SUBSCRIBER, &SUBSCRIBER_COMMANDS[..])),
            4 => Some((WAITER, WAITING_STREAM_COMMANDS)),
            _ => None,
        };
        if let Some((connection, commands)) = start {
            let words = any_words_of(random, commands);
            let waking_commands = if is_stream_read(&words) {
                let create = ["XGROUP", "CREATE", "#8", "1", "$", "MKSTREAM"];
                steps.push(Step {
                    connection: READER,
                    with_last: false,
                    words: create.map(|word| word.into()).to_vec(),
                });
                WAKING_STREAM_COMMANDS
            } else {
                &WAKING_COMMANDS
            };
            steps.push(Step {
                connection,
                with_last: false,
                words,
            });
            let waking = random.below(CONNECTIONS);
            if connection == WAITER && waiting[waking].is_empty() {
                waiting[waking] = any_waking_commands(random, waking_commands);
            }
        }
        let with_last = together && !waiting[connection].is_empty() || random.below(5) == 0;
        if !with_last {
            connection = random.below(CONNECTIONS);
        }
        if waiting[connection].is_empty() {
            waiting[connection] = any_commands(random);
            together = random.below(2) == 0;
        }
        let next = waiting[connection].pop_front();
        steps.extend(next.map(|words| Step {
            connection,
            with_last,
            words,
        }));
    }
    for database in USED_DATABASES {
        let mut reads = vec![vec![b"SELECT".as_slice(), database]];
        for key in KEYS
            .into_iter()
            .chain([SAME_SCORE_KEY, LIST_KEY, SET_KEY, HASH_KEY, b"1"])
            .chain([WORLD_KEY, INLAND_KEY])
        {
            reads.extend([
                vec![b"GET", key],
                vec![b"TTL", key],
                vec![b"PTTL", key],
                vec![b"HGETALL", key],
                [&[b"HPTTL", key, b"FIELDS", b"5"], &FIELDS[..]].concat(),
                vec![b"LRANGE", key, b"0", b"-1"],
                vec![b"SMEMBERS", key],
                vec![b"ZRANGE", key, b"0", b"-1", b"WITHSCORES"],
            ]);
        }
        reads.extend(UNIQUE_KEYS.map(|key| vec![b"PFCOUNT", key]));
        reads.extend([
            vec![b"XRANGE", STREAM_KEY, b"-", b"+"],
            vec![b"XINFO", b"GROUPS", STREAM_KEY],
            vec![b"XPENDING", STREAM_KEY, b"1"],
            vec![b"XPENDING", STREAM_KEY, b"2"],
            vec![b"PHPATHCOUNT", PATHS_KEY],
        ]);
        reads.extend(PATH_NAMES.map(|path| vec![b"PHGETALL", PATHS_KEY, path]));
        steps.extend(reads.into_iter().map(|words| Step {
            connection: READER,
            with_last: true,
            words: words.into_iter().map(<[u8]>::to_vec).collect(),
        }));
    }
    steps
}

fn is_quit(step: &Step) -> bool {
    step.words[0].eq_ignore_ascii_case(b"QUIT")
}

fn is_exec(step: &Step) -> bool {
    step.words[0].eq_ignore_ascii_case(b"EXEC")
}

fn is_discard(step: &Step) -> bool {
    step.words[0].eq_ignore_ascii_case(b"DISCARD")
}

fn is_reset(step: &Step) -> bool {
    step.words[0].eq_ignore_ascii_case(b"RESET")
}

fn split_replies(reply: &[u8], count: usize) -> Option<Vec<Vec<u8>>> {
    let mut rest = reply.strip_prefix(format!("*{count}\r\n").as_bytes())?;
    let replies = (0..count).map(|_| {
        let mut reply = Vec::new();
        read_reply(&mut rest, &mut reply).ok().map(|()| reply)
    });
    replies.collect()
}

fn is_same_exec(queued: &[&Step], valkey: &[u8], hotkeep: &[u8]) -> bool {
    let [valkey, hotkeep] = [valkey, hotkeep].map(|reply| split_replies(reply, queued.len()));
    valkey.zip(hotkeep).is_some_and(|(valkey, hotkeep)| {
        let replies = queued.iter().zip(valkey.iter().zip(&hotkeep));
        let other_sum = replies
            .clone()
            .position(|(step, (valkey, hotkeep))| is_float_step(&step.words) && valkey != hotkeep);
        let compared = other_sum.map_or(queued.len(), |place| place + 1);
        replies
            .take(compared)
            .all(|(step, (valkey, hotkeep))| is_same(&step.words, valkey, hotkeep))
    })
}

fn is_same(words: &[Vec<u8>], valkey: &[u8], hotkeep: &[u8]) -> bool {
    valkey == hotkeep
        || KNOWN_DIFFERENCES.iter().any(|known| {
            words[0].eq_ignore_ascii_case(known.command.as_bytes())
                && (known.is_expected)(words, valkey, hotkeep)
        })
}

fn shown(result: &io::Result<()>, reply: &[u8]) -> String {
    let reply = reply.escape_ascii();
    match result {
        Ok(()) => format!("\"{reply}\""),
        Err(error) => format!("\"{reply}\", then {error}"),
    }
}

fn read_until_last_ping(input: &mut impl BufRead, replies: &mut Vec<u8>) -> io::Result<()> {
    loop {
        let start = replies.len();
        read_reply(input, replies)?;
        if LAST_PONGS.contains(&&replies[start..]) {
            replies.truncate(start);
            return Ok(());
        }
    }
}

fn read_replies(mut input: &[u8]) -> Vec<Vec<u8>> {
    let mut replies = Vec::new();
    while !input.is_empty() {
        let mut reply = Vec::new();
        let is_read = read_reply(&mut input, &mut reply).is_ok();
        replies.push(reply);
        if !is_read {
            break;
        }
    }
    replies
}

fn split_messages(words: &[Vec<u8>], replies: &[u8]) -> [Vec<Vec<u8>>; 3] {
    let [mut ordered, mut unordered, mut counts] = [const { Vec::new() }; 3];
    let replies = read_replies(replies);
    let is_refused = replies.last().is_some_and(|reply| reply.starts_with(b"-"));
    let own = (words.len() - 1) * usize::from(!is_refused);
    // The channels of a slot that has left end in any order, before the reply.
    let count_before = replies.len().saturating_sub(own);
    for (place, mut reply) in replies.into_iter().enumerate() {
        let starts_with = |kind: &[u8]| reply.get(4..).is_some_and(|rest| rest.starts_with(kind));
        if starts_with(b"$8\r\npmessage") {
            unordered.push(reply);
        } else if words.len() == 1
            && (starts_with(b"$11\r\nunsubscribe") || starts_with(b"$12\r\npunsubscribe"))
            || (place < count_before || !is_one_of(words, &["SUNSUBSCRIBE"]))
                && starts_with(b"$12\r\nsunsubscribe")
        {
            let end = reply.iter().rposition(|byte| *byte == b':').unwrap_or(0);
            counts.push(reply.split_off(end));
            unordered.push(reply);
        } else {
            ordered.push(reply);
        }
    }
    unordered.sort();
    [ordered, unordered, counts]
}

fn wake(
    connections: &mut [Vec<BufReader<TcpStream>>],
    words: &[Vec<u8>],
    is_replica: bool,
) -> io::Result<[Vec<u8>; 2]> {
    let is_pop = is_one_of(words, &["BLMPOP", "BZMPOP"]);
    let streams = words
        .iter()
        .position(|word| word.eq_ignore_ascii_case(b"STREAMS"));
    let key = &words[if is_pop {
        3
    } else {
        streams.map_or(1, |place| place + 1)
    }];
    let add: &[&[u8]] = if streams.is_some() {
        &[b"XADD", key, b"18446744073709551615-1", b"a", b"end"]
    } else if words[0].to_ascii_uppercase().starts_with(b"BZ") {
        &[b"ZADD", key, b"1", b"end"]
    } else {
        &[b"RPUSH", key, b"end"]
    };
    let mut replies = [const { Vec::new() }; 2];
    let writer = [READER, WRITER][usize::from(is_replica)];
    for (server, reply) in connections.iter_mut().zip(&mut replies) {
        for words in [&[b"DEL", &key[..]], add] {
            let words: Vec<_> = words.iter().map(|word| word.to_vec()).collect();
            server[writer].get_mut().write_all(&request(&words))?;
            read_reply(&mut server[writer], &mut Vec::new())?;
        }
        read_reply(&mut server[WAITER], reply)?;
        // Nothing could be added to the stream after the largest number.
        if streams.is_some() {
            let delete = [b"DEL".to_vec(), key.clone()];
            server[writer].get_mut().write_all(&request(&delete))?;
            read_reply(&mut server[writer], &mut Vec::new())?;
        }
    }
    Ok(replies)
}

fn compare(servers: &[Server; 2], steps: &[Step]) -> io::Result<Result<usize, Difference>> {
    let mut connections = Vec::new();
    for server in servers {
        for mut connection in [server.connect_alone()?, server.open(OTHER)?] {
            for words in EMPTY {
                let words: Vec<_> = words.iter().map(|&word| word.into()).collect();
                connection.get_mut().write_all(&request(&words))?;
                read_reply(&mut connection, &mut Vec::new())?;
            }
        }
        clusters::wait_for_writes(server)?;
        let opened: io::Result<Vec<_>> = (0..=WRITER).map(|place| server.open(place)).collect();
        connections.push(opened?);
    }
    let mut queued = [const { Vec::new() }; WRITER + 1];
    let is_replica = servers[0].is_replica;
    let mut waiting: Option<&Step> = None;
    let mut dumps = [b"dump".to_vec(), b"dump".to_vec()];
    let mut hash = b"hash".to_vec();
    let mut position = 0;
    let groups = steps.chunk_by(|a, b| {
        b.with_last
            && a.connection == b.connection
            && !is_quit(a)
            && !is_scan(&a.words)
            && !is_choice(&a.words)
            && !is_one_of(&a.words, &["DUMP", "SCRIPT"])
    });
    for group in groups {
        let ends_waiting = [READER, WAITER].contains(&group[0].connection)
            || clusters::is_change_of_slots(&group[0]);
        if ends_waiting && let Some(step) = waiting.take() {
            let mut replies = wake(&mut connections, &step.words, is_replica)?;
            for server in servers {
                clusters::wait_for_writes(server)?;
            }
            for (server, reply) in servers.iter().zip(&mut replies) {
                server.hide_port(reply);
            }
            let [valkey, hotkeep] = replies;
            if !is_same(&step.words, &valkey, &hotkeep) {
                return Ok(Err(Difference {
                    position,
                    valkey: shown(&Ok(()), &valkey),
                    hotkeep: shown(&Ok(()), &hotkeep),
                }));
            }
        }
        if group[0].connection == MOVER {
            for server in servers {
                clusters::move_slot(server, &group[0].words)?;
            }
            position += 1;
            continue;
        }
        let is_long = group[0].connection == WAITER && is_waiting(&group[0].words);
        if is_long {
            waiting = Some(&group[0]);
        }
        for (server, dump) in connections.iter_mut().zip(&dumps) {
            let mut requests = if is_long { PING.to_vec() } else { Vec::new() };
            requests.extend(
                group
                    .iter()
                    .flat_map(|step| request(&with_hash(with_dump(&step.words, dump), &hash))),
            );
            if group[0].connection == SUBSCRIBER {
                requests.extend(LAST_PING);
            }
            let _ = server[group[0].connection].get_mut().write_all(&requests);
        }
        let mut other_sum = false;
        for step in group {
            let [valkey, hotkeep] = [0, 1].map(|server| {
                let mut reply = Vec::new();
                let input = &mut connections[server][step.connection];
                let mut result = if step.connection == SUBSCRIBER {
                    read_until_last_ping(input, &mut reply)
                } else {
                    read_reply(input, &mut reply)
                };
                if result.is_ok() && is_quit(step) {
                    result = input.read_to_end(&mut reply).map(drop);
                }
                if result.is_ok() && is_scan(&step.words) {
                    result = walk(input, &step.words, &mut reply);
                }
                if result.is_ok() && is_choice(&step.words) {
                    result = check_choice(input, &step.words, &reply);
                }
                servers[server].hide_port(&mut reply);
                (result, reply)
            });
            if other_sum {
                continue;
            }
            let complete = valkey.0.is_ok() && hotkeep.0.is_ok();
            let queue = &mut queued[step.connection];
            let same = is_same(&step.words, &valkey.1, &hotkeep.1)
                || is_exec(step) && is_same_exec(queue, &valkey.1, &hotkeep.1)
                || step.connection == SUBSCRIBER
                    && split_messages(&step.words, &valkey.1)
                        == split_messages(&step.words, &hotkeep.1);
            if !complete || !same {
                return Ok(Err(Difference {
                    position,
                    valkey: shown(&valkey.0, &valkey.1),
                    hotkeep: shown(&hotkeep.0, &hotkeep.1),
                }));
            }
            if is_one_of(&step.words, &["DUMP"])
                && let (Some(valkey), Some(hotkeep)) = (read_dump(&valkey.1), read_dump(&hotkeep.1))
            {
                dumps = [valkey.to_vec(), hotkeep.to_vec()];
            }
            if is_one_of(&step.words, &["SCRIPT"]) && valkey.1.starts_with(b"$40\r\n") {
                hash = valkey.1[5..45].to_vec();
            }
            let has_float_step = is_float_step(&step.words)
                || is_exec(step) && queue.iter().any(|step| is_float_step(&step.words));
            other_sum = has_float_step && valkey.1 != hotkeep.1;
            if valkey.1 == b"+QUEUED\r\n" {
                queue.push(step);
            } else if is_exec(step)
                || is_quit(step)
                || is_discard(step) && valkey.1 == b"+OK\r\n"
                || is_reset(step) && valkey.1 == b"+RESET\r\n"
            {
                queue.clear();
            }
            if is_quit(step) {
                for (server, opened) in servers.iter().zip(&mut connections) {
                    opened[step.connection] = server.open(step.connection)?;
                }
            }
            position += 1;
        }
        if group[0].connection >= OTHER {
            for server in servers {
                clusters::wait_for_writes(server)?;
            }
        }
        if other_sum {
            break;
        }
    }
    if let Some(step) = waiting {
        wake(&mut connections, &step.words, is_replica)?;
    }
    Ok(Ok(position))
}

fn shorten(
    servers: &[Server; 2],
    steps: &mut Vec<Step>,
    mut difference: Difference,
) -> io::Result<Difference> {
    let deadline = Instant::now() + SHORTEN_TIME;
    steps.truncate(difference.position + 1);
    let mut place = steps.len();
    while place > 0 && Instant::now() < deadline {
        place -= 1;
        if clusters::is_reset(&steps[place]) {
            continue;
        }
        let mut fewer = steps.clone();
        fewer.remove(place);
        if let Err(found) = compare(servers, &fewer)? {
            fewer.truncate(found.position + 1);
            place = fewer.len().min(place);
            *steps = fewer;
            difference = found;
        }
    }
    Ok(difference)
}

fn report(seed: u64, steps: &[Step], difference: &Difference) {
    println!("the replies differ in the sequence with seed {seed}:");
    for step in &steps[steps.len().saturating_sub(SHOWN)..] {
        let words = step.words.iter();
        let words: Vec<_> = words
            .map(|word| format!("\"{}\"", word.escape_ascii()))
            .collect();
        let with_last = if step.with_last { " with the last" } else { "" };
        println!(
            "  connection {}{with_last}: {}",
            step.connection,
            words.join(" ")
        );
    }
    println!("valkey:  {}", difference.valkey);
    println!("hotkeep: {}", difference.hotkeep);
}

fn number(variable: &str, default: u64) -> io::Result<u64> {
    let number = env::var(variable).map(|text| text.parse());
    number.unwrap_or(Ok(default)).map_err(io::Error::other)
}

fn main() -> io::Result<ExitCode> {
    if env::args().nth(1).as_deref() == Some("replicas") {
        return replicas::main();
    }
    let start = Instant::now();
    let names = ["VALKEY_BIN", "HOTKEEP_BIN"];
    if env::args().nth(1).as_deref() == Some("clusters") {
        return clusters::main(names, start);
    }
    let servers = [Server::start(names[0])?, Server::start(names[1])?];
    compare_all(&servers, any_steps, start)
}

fn compare_all(
    servers: &[Server; 2],
    any_steps: fn(&mut Random) -> Vec<Step>,
    start: Instant,
) -> io::Result<ExitCode> {
    let mut commands = 0;
    let first = number("FIRST_SEED", 0)?;
    let sequences = number("SEQUENCES", SEQUENCES)?;
    let most_differences = number("MOST_DIFFERENCES", 1)?;
    let mut differences = 0;
    for seed in first..first + sequences {
        let mut steps = any_steps(&mut Random::new(seed));
        match compare(servers, &steps)? {
            Ok(compared) => commands += compared,
            Err(difference) => {
                let difference = shorten(servers, &mut steps, difference)?;
                report(seed, &steps, &difference);
                differences += 1;
                if differences == most_differences {
                    break;
                }
            }
        }
    }
    if differences > 0 {
        return Ok(ExitCode::FAILURE);
    }
    for known in KNOWN_DIFFERENCES {
        println!("known difference in {}: {}", known.command, known.reason);
    }
    println!(
        "{sequences} sequences with {commands} commands gave the same replies in {:.1} seconds",
        start.elapsed().as_secs_f64()
    );
    Ok(ExitCode::SUCCESS)
}
