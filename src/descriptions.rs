use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use crate::measures::hold;
use crate::{Key, bulk, bulks, set_kind, write_integer};

type Group = [&'static str; 3];
type Subcommand = (String, i64, Group);
type Written = HashMap<(i64, String), Vec<u8>>;

static KNOWN_GROUPS: LazyLock<HashMap<&str, Group>> = LazyLock::new(|| {
    let groups = GROUPS.lines().filter_map(read_group);
    let named = groups.flat_map(|(group, names)| names.split(' ').map(move |name| (name, group)));
    named.collect()
});
static WRITTEN: LazyLock<Mutex<Written>> = LazyLock::new(Mutex::default);
static KNOWN_TIPS: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    let groups = TIPS.lines().filter_map(|group| group.split_once('|'));
    let named = groups.flat_map(|(tips, names)| names.split(' ').map(move |name| (name, tips)));
    named.collect()
});
static KNOWN_SUBCOMMANDS: LazyLock<HashMap<&str, Vec<Subcommand>>> = LazyLock::new(|| {
    let groups = SUBCOMMANDS.lines().filter_map(read_group);
    let commands = groups.filter_map(|(_, names)| Some(names.split_once(' ')?.0));
    commands
        .map(|command| (command, list_subcommands(command)))
        .collect()
});

const NOTES: [&str; 10] = [
    "Condition keys are determined by EXEC condition tokens.",
    "For the optional BY/GET keyword. It is marked 'unknown' because the key names derive \
     from the content of the key we sort",
    "For the optional STORE keyword. It is marked 'unknown' because the keyword can appear \
     anywhere in the argument array",
    "This command allows both access and modification of the key",
    "RW and UPDATE because it changes the TTL",
    "RW because it may change the internal representation of the key, and propagate to \
     replicas",
    "RW and ACCESS due to the optional `GET` argument",
    "UPDATE instead of INSERT because of the optional trimming feature",
    "We cannot tell how the keys will be used so we assume the worst, RW and UPDATE",
    "We cannot tell how the keys will be used so we assume the worst, RO and ACCESS",
];

const GROUPS: &str = "\
    noscript loading stale fast no_auth allow_busy|fast connection||auth hello quit reset\n\
    |slow||client xgroup xinfo acl cluster config function memory object pubsub script \
        commandlog hotkeys latency module slowlog\n\
    noscript loading stale fast allow_busy|fast transaction||discard unwatch\n\
    loading stale fast|fast connection||echo readonly readwrite\n\
    noscript loading stale no_mandatory_keys movablekeys|slow transaction|RO+access@?!0|exec\n\
    admin noscript stale|admin slow dangerous||failover\n\
    loading stale|slow dangerous||info\n\
    noscript loading stale fast no_multi allow_busy|fast transaction||multi\n\
    fast|fast connection||ping asking\n\
    pubsub noscript loading stale|pubsub slow||psubscribe punsubscribe subscribe unsubscribe\n\
    pubsub loading stale fast|pubsub fast||publish\n\
    admin noscript stale no_async_loading|admin slow dangerous||replicaof slaveof\n\
    noscript loading stale fast|admin fast dangerous||role\n\
    loading stale fast allow_busy|fast connection||select\n\
    pubsub loading stale fast|pubsub fast|not_key@1|spublish\n\
    pubsub noscript loading stale|pubsub slow|not_key@1/-1:1:0|ssubscribe sunsubscribe\n\
    blocking|slow blocking connection||wait waitaof\n\
    noscript loading stale fast no_multi allow_busy|fast transaction|RO@1/-1:1:0|watch\n\
    write denyoom|keyspace write slow|RO+access@1 OW+update@2|copy\n\
    readonly|keyspace read slow|not_key@1|clusterscan\n\
    readonly fast|keyspace read fast||dbsize\n\
    write|keyspace write slow|RM+delete@1/-1:1:0|del\n\
    readonly|keyspace read slow|RO+access@1|dump\n\
    readonly fast|keyspace read fast|RO@1/-1:1:0|exists touch\n\
    write fast|keyspace write fast|RW+update@1|expire expireat persist pexpire pexpireat\n\
    readonly fast|keyspace read fast|RO+access@1|expiretime pexpiretime pttl ttl\n\
    write|keyspace write slow dangerous||flushall flushdb\n\
    readonly|keyspace read slow dangerous||keys\n\
    write movablekeys|keyspace write slow dangerous|RW+access+delete@3 \
        RW+access+delete+incomplete@KEYS:-2/-1:1:0|migrate\n\
    write fast|keyspace write fast|RW+access+update@1|move\n\
    readonly|keyspace read slow||randomkey scan\n\
    write|keyspace write slow|RW+access+delete@1 OW+update@2|rename\n\
    write fast|keyspace write fast|RW+access+delete@1 OW+insert@2|renamenx\n\
    write denyoom|keyspace write slow dangerous|OW+update@1|restore\n\
    write denyoom asking|keyspace write slow dangerous|OW+update@1|restore-asking\n\
    write denyoom movablekeys|write set sortedset list slow dangerous|RO+access@1 \
        RO+access@?!1 OW+update@?!2|sort\n\
    readonly movablekeys|read set sortedset list slow dangerous|RO+access@1 \
        RO+access@?!1|sort_ro\n\
    write fast|keyspace write fast dangerous||swapdb\n\
    readonly fast|keyspace read fast|RO@1|type\n\
    write fast|keyspace write fast|RM+delete@1/-1:1:0|unlink\n\
    write denyoom fast|write string fast|RW+insert@1|append\n\
    readonly|read bitmap slow|RO+access@1|bitcount bitpos\n\
    write denyoom|write bitmap slow|RW+access+update+variable_flags@1!3|bitfield\n\
    readonly fast|read bitmap fast|RO+access@1|bitfield_ro getbit\n\
    write denyoom|write bitmap slow|OW+update@2 RO+access@3/-1:1:0|bitop\n\
    write denyoom fast|write string fast|RW+access+update@1|decr decrby getset incr incrby \
        incrbyfloat increx\n\
    write fast|write string fast|RM+delete@1|delex delifeq\n\
    readonly fast|read string fast|RO+access@1|get\n\
    write fast|write string fast|RW+access+delete@1|getdel\n\
    write fast|write string fast|RW+access+update@1!4|getex\n\
    readonly|read string slow|RO+access@1|getrange substr\n\
    readonly|read string slow|RO+access@1/1:1:0|lcs\n\
    readonly fast|read string fast|RO+access@1/-1:1:0|mget\n\
    write denyoom|write string slow|OW+update@1/-1:2:0|mset\n\
    write denyoom movablekeys|write string slow|OW+update@1/keys:0:1:2|msetex\n\
    write denyoom|write string slow|OW+insert@1/-1:2:0|msetnx\n\
    write denyoom fast|write hyperloglog fast|RW+insert@1|pfadd\n\
    readonly|read hyperloglog slow|RW+access@1/-1:1:0!5|pfcount\n\
    write denyoom admin|write hyperloglog admin slow dangerous|RW+access@2|pfdebug\n\
    admin|hyperloglog admin slow dangerous||pfselftest\n\
    write denyoom|write hyperloglog slow|RW+access+insert@1 RO+access@2/-1:1:0|pfmerge\n\
    write denyoom|write string slow|OW+update@1|psetex setex\n\
    write denyoom|write string slow|RW+access+update+variable_flags@1!6|set\n\
    write denyoom|write bitmap slow|RW+access+update@1|setbit\n\
    write denyoom fast|write string fast|OW+insert@1|setnx\n\
    write denyoom|write string slow|RW+update@1|setrange\n\
    readonly fast|read string fast|RO@1|strlen\n\
    write fast|write hash fast|RW+delete@1|hdel\n\
    readonly fast|read hash fast|RO@1|hexists hlen hstrlen\n\
    write fast|write hash fast|RW+update@1|hexpire hexpireat hpersist hpexpire hpexpireat\n\
    readonly fast|read hash fast|RO+access@1|hexpiretime hget hmget hpexpiretime hpttl httl\n\
    readonly|read hash slow|RO+access@1|hgetall hkeys hrandfield hscan hvals\n\
    write fast|write hash fast|RW+access+delete@1|hgetdel\n\
    write fast|write hash fast|RW+access+update@1|hgetex\n\
    write denyoom fast|write hash fast|RW+access+update@1|hincrby hincrbyfloat\n\
    write denyoom fast|write hash fast|RW+update@1|hmset hset\n\
    write denyoom fast|write hash fast|RW+insert@1|hsetex hsetnx\n\
    write|write slow pathhash|RW+access+delete@1|phdel\n\
    readonly fast|read fast pathhash|RO+access@1|phget phmget phpathexists\n\
    readonly|read slow pathhash|RO+access@1|phgetall phpathcount phpathscan phprefixes phscan\n\
    write denyoom fast|write fast pathhash|RW+update@1|phmset phset\n\
    write|write slow pathhash|RW+delete@1|phpathdel\n\
    readonly|read list slow|RO+access@1|lindex lpos lrange\n\
    write denyoom|write list slow|RW+insert@1|linsert\n\
    readonly fast|read list fast|RO@1|llen\n\
    write denyoom|write list slow|RW+access+delete@1 RW+insert@2|lmove rpoplpush\n\
    write movablekeys|write list slow|RW+access+delete@1/keys:0:1:1|lmpop\n\
    write fast|write list fast|RW+access+delete@1|lpop rpop\n\
    write denyoom fast|write list fast|RW+insert@1|lpush lpushx rpush rpushx\n\
    write|write list slow|RW+delete@1|lrem ltrim\n\
    write denyoom|write list slow|RW+update@1|lset\n\
    write denyoom fast|write set fast|RW+insert@1|sadd\n\
    readonly fast|read set fast|RO@1|scard sismember\n\
    readonly|read set slow|RO+access@1/-1:1:0|sdiff sinter sunion\n\
    write denyoom|write set slow|OW+update@1 RO+access@2/-1:1:0|sdiffstore sinterstore \
        sunionstore\n\
    readonly movablekeys|read set slow|RO+access@1/keys:0:1:1|sintercard\n\
    readonly|read set slow|RO+access@1|smembers srandmember sscan\n\
    readonly fast|read set fast|RO+access@1|smismember\n\
    write fast|write set fast|RW+access+delete@1 RW+insert@2|smove\n\
    write fast|write set fast|RW+access+delete@1|spop\n\
    write fast|write set fast|RW+delete@1|srem\n\
    write denyoom fast|write sortedset fast|RW+update@1|zadd\n\
    readonly fast|read sortedset fast|RO@1|zcard\n\
    readonly fast|read sortedset fast|RO+access@1|zcount zlexcount zmscore zrank zrevrank \
        zscore\n\
    readonly movablekeys|read sortedset slow|RO+access@1/keys:0:1:1|zdiff zinter zintercard \
        zunion\n\
    write denyoom movablekeys|write sortedset slow|OW+update@1 \
        RO+access@2/keys:0:1:1|zdiffstore zinterstore zunionstore\n\
    write denyoom fast|write sortedset fast|RW+access+update@1|zincrby\n\
    write movablekeys|write sortedset slow|RW+access+delete@1/keys:0:1:1|zmpop\n\
    write fast|write sortedset fast|RW+access+delete@1|zpopmax zpopmin\n\
    readonly|read sortedset slow|RO+access@1|zrandmember zrange zrangebylex zrangebyscore \
        zrevrange zrevrangebylex zrevrangebyscore zscan\n\
    write denyoom|write sortedset slow|OW+update@1 RO+access@2|zrangestore\n\
    write fast|write sortedset fast|RW+delete@1|zrem\n\
    write|write sortedset slow|RW+delete@1|zremrangebylex zremrangebyrank zremrangebyscore\n\
    write fast|write stream fast|RW+update@1|xack xackdel xclaim xdelex\n\
    write denyoom fast|write stream fast|RW+update@1!7|xadd\n\
    write fast|write stream fast|RW+delete@1|xautoclaim xdel\n\
    readonly fast|read stream fast|RO@1|xlen\n\
    readonly|read stream slow|RO+access@1|xpending xrange xrevrange\n\
    write denyoom fast|write stream fast|RW+update@1|xsetid\n\
    write|write stream slow|RW+delete@1|xtrim\n\
    write denyoom|write geo slow|RW+update@1|geoadd\n\
    readonly|read geo slow|RO+access@1|geodist geohash geopos georadiusbymember_ro \
        georadius_ro geosearch\n\
    write denyoom movablekeys|write geo slow|RO+access@1 OW+update+variable_flags@STORE:6 \
        OW+update+variable_flags@STOREDIST:6|georadius\n\
    write denyoom movablekeys|write geo slow|RO+access@1 OW+update+variable_flags@STORE:5 \
        OW+update+variable_flags@STOREDIST:5|georadiusbymember\n\
    write denyoom|write geo slow|OW+update@1 RO+access@2|geosearchstore\n\
    loading stale|slow connection||command\n\
    loading stale fast|admin fast dangerous||lastsave\n\
    loading stale fast|fast||time\n\
    admin noscript no_async_loading|admin slow dangerous||bgrewriteaof bgsave\n\
    admin noscript loading stale|admin slow dangerous||debug monitor\n\
    readonly fast|read fast||lolwut\n\
    admin noscript no_async_loading no_multi|admin slow dangerous||save\n\
    admin noscript loading stale no_multi allow_busy|admin slow dangerous||shutdown\n\
    write denyoom blocking|write list slow blocking|RW+access+delete@1 RW+insert@2|blmove \
        brpoplpush\n\
    write blocking movablekeys|write list slow blocking|RW+access+delete@2/keys:0:1:1|blmpop\n\
    write blocking|write list slow blocking|RW+access+delete@1/-2:1:0|blpop brpop\n\
    write blocking movablekeys|write sortedset slow \
        blocking|RW+access+delete@2/keys:0:1:1|bzmpop\n\
    write blocking fast|write sortedset fast blocking|RW+access+delete@1/-2:1:0|bzpopmax \
        bzpopmin\n\
    readonly blocking movablekeys|read stream slow blocking|RO+access@STREAMS:1/-1:1:2|xread\n\
    write blocking movablekeys|write stream slow \
        blocking|RO+access@STREAMS:4/-1:1:2|xreadgroup\n\
    noscript stale skip_monitor no_mandatory_keys movablekeys|slow \
        scripting|RW+access+update@2/keys:0:1:1!8|eval fcall\n\
    noscript stale skip_monitor no_mandatory_keys movablekeys|slow \
        scripting|RW+access+update@2/keys:0:1:1|evalsha\n\
    readonly noscript stale skip_monitor no_mandatory_keys movablekeys|slow \
        scripting|RO+access@2/keys:0:1:1|evalsha_ro\n\
    readonly noscript stale skip_monitor no_mandatory_keys movablekeys|slow \
        scripting|RO+access@2/keys:0:1:1!9|eval_ro fcall_ro";

const SUBCOMMANDS: &str = "\
    noscript loading stale|slow||acl cat:-2 genpass:-2 whoami:2\n\
    admin noscript loading stale|admin slow dangerous||acl delrole:-3 deluser:-3 digest:2 dryrun:-4 \
        getrole:3 getuser:3 list:2 load:2 log:-2 roles:2 save:2 setrole:-3 setuser:-3 users:2\n\
    loading stale|slow||acl help:2\n\
    noscript loading stale allow_busy|slow connection||client getname:2 id:2 no-touch:3 setinfo:4 \
        setname:3\n\
    loading stale|slow connection||client help:2\n\
    noscript loading stale|slow connection||client caching:3 getredir:2 \
        import-source:3 info:2 tracking:-3 trackinginfo:2\n\
    admin noscript loading stale|admin slow dangerous connection||client kill:-3 list:-2 \
        pause:-3 unblock:-3 unpause:2\n\
    admin noscript loading stale allow_busy|admin slow dangerous connection||client no-evict:3\n\
    admin stale no_async_loading|admin slow dangerous||cluster addslots:-3 addslotsrange:-4 \
        bumpepoch:2 cancelslotmigrations:2 delslots:-3 delslotsrange:-4 failover:-2 flushslots:2 \
        forget:3 getslotmigrations:2 meet:-4 migrateslots:-4 saveconfig:2 set-config-epoch:3 \
        setslot:-4 syncslots:-3\n\
    admin stale|admin slow dangerous||cluster count-failure-reports:3 replicas:3 slaves:3\n\
    stale|slow||cluster countkeysinslot:3 getkeysinslot:4 keyslot:3 links:2\n\
    write admin no_async_loading|keyspace write admin slow dangerous||cluster flushslot:-3\n\
    loading stale|slow||cluster help:2 info:2 myid:2 myshardid:2 nodes:2 shards:2 slot-stats:-4 \
        slots:2\n\
    admin noscript stale no_async_loading|admin slow dangerous||cluster replicate:-3\n\
    admin noscript stale|admin slow dangerous||cluster reset:-2\n\
    loading stale|slow||commandlog help:2\n\
    admin loading stale|admin slow dangerous||commandlog get:4 len:3 reset:3\n\
    loading stale|slow connection||command count:2 docs:-2 getkeys:-3 getkeysandflags:-3 help:2 \
        info:-2 list:-2\n\
    loading stale|slow||config help:2\n\
    admin noscript loading stale|admin slow dangerous||config get:-3 info:-3 resetstat:2 \
        rewrite:2 set:-4\n\
    write noscript|write slow scripting||function delete:3 flush:-2\n\
    noscript|slow scripting||function dump:2 list:-2\n\
    loading stale|slow scripting||function help:2\n\
    noscript allow_busy|slow scripting||function kill:2 stats:2\n\
    write denyoom noscript|write slow scripting||function load:-3 restore:-3\n\
    admin loading stale|admin slow dangerous||hotkeys get:2 reset:2\n\
    loading stale|slow||hotkeys help:2\n\
    loading stale|slow||latency help:2\n\
    admin noscript loading stale|admin slow dangerous||latency doctor:2 graph:3 histogram:-2 \
        history:3 latest:2 reset:-2\n\
    loading stale|slow||memory help:2\n\
    readonly|read slow|RO@2|memory usage:-3\n\
    |slow||memory doctor:2 stats:2\n\
    loading|slow||memory malloc-stats:2 purge:2\n\
    loading stale|slow||module help:2\n\
    admin noscript|admin slow dangerous||module list:2\n\
    readonly|keyspace read slow|RO@2|object encoding:3 freq:3 idletime:3 refcount:3\n\
    loading stale|keyspace slow||object help:2\n\
    loading stale|slow||pubsub help:2\n\
    pubsub loading stale|pubsub slow||pubsub channels:-2 numpat:2 numsub:-2 shardchannels:-2 \
        shardnumsub:-2\n\
    noscript stale|slow scripting||script exists:-3 flush:-2 show:3\n\
    loading stale|slow scripting||script help:2\n\
    noscript allow_busy|slow scripting||script kill:2\n\
    denyoom noscript stale|slow scripting||script load:3\n\
    loading stale|slow||slowlog help:2\n\
    admin loading stale|admin slow dangerous||slowlog get:-2 len:2 reset:2\n\
    write denyoom|write stream slow|RW+insert@2|xgroup create:-5 createconsumer:5\n\
    write|write stream slow|RW+delete@2|xgroup delconsumer:5 destroy:4\n\
    loading stale|stream slow||xgroup help:2\n\
    write|write stream slow|RW+update@2|xgroup setid:-5\n\
    readonly|read stream slow|RO+access@2|xinfo consumers:4 groups:3 stream:-3\n\
    loading stale|stream slow||xinfo help:2";

const TIPS: &str = "\
    nondeterministic_output|client|info client|list cluster|bumpepoch \
        cluster|count-failure-reports cluster|getkeysinslot cluster|info cluster|links \
        cluster|myshardid cluster|nodes cluster|replicas cluster|shards cluster|slaves \
        cluster|slots dump hrandfield hscan lastsave migrate object|encoding object|freq \
        object|idletime object|refcount phscan pttl spop srandmember sscan time ttl xadd \
        xautoclaim xclaim xinfo|consumers xpending xtrim zrandmember zscan\n\
    nondeterministic_output request_policy:all_shards response_policy:special|function|stats info\n\
    nondeterministic_output request_policy:special response_policy:special|clusterscan scan\n\
    nondeterministic_output_order|command command|docs command|info command|list function|list \
        hgetall hkeys hvals module|list phgetall sdiff sinter smembers sunion\n\
    request_policy:all_shards nondeterministic_output_order|keys\n\
    request_policy:all_shards response_policy:agg_min|wait waitaof\n\
    request_policy:all_shards response_policy:agg_sum|dbsize\n\
    request_policy:all_shards response_policy:all_succeeded|flushall flushdb function|delete \
        function|flush function|load function|restore ping\n\
    request_policy:all_shards response_policy:special nondeterministic_output|randomkey\n\
    request_policy:multi_shard|mget\n\
    request_policy:multi_shard response_policy:agg_sum|del exists touch unlink\n\
    request_policy:multi_shard response_policy:all_succeeded|mset msetex\n\
    request_policy:all_nodes response_policy:all_succeeded|acl|delrole acl|deluser acl|save \
        acl|setrole acl|setuser client|setinfo client|setname commandlog|reset \
        config|resetstat config|rewrite config|set script|flush script|load slowlog|reset\n\
    nondeterministic_output request_policy:all_shards|cluster|slot-stats\n\
    request_policy:all_nodes nondeterministic_output|commandlog|get slowlog|get\n\
    request_policy:all_nodes response_policy:agg_sum nondeterministic_output|commandlog|len \
        slowlog|len\n\
    request_policy:all_shards response_policy:one_succeeded|function|kill script|kill\n\
    nondeterministic_output request_policy:all_nodes response_policy:special|latency|doctor \
        latency|histogram latency|history latency|latest\n\
    request_policy:all_nodes response_policy:agg_sum|latency|reset\n\
    request_policy:all_shards response_policy:agg_logical_and|script|exists\n\
    nondeterministic_output request_policy:all_shards response_policy:special|memory|doctor \
        memory|malloc-stats memory|stats\n\
    request_policy:all_shards response_policy:all_succeeded|memory|purge";

fn write_flags(kind: char, start: &str, flags: &str, separator: char, replies: &mut Vec<u8>) {
    let flags = flags.split(separator).filter(|flag| !flag.is_empty());
    write_integer(kind as u8, flags.clone().count() as i64, replies);
    for flag in flags {
        for part in ["+", start, flag, "\r\n"] {
            replies.extend(part.as_bytes());
        }
    }
}

fn write_part(
    part: &str,
    kind: &str,
    values: &[(&str, &str)],
    protocol: i64,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let sign = if protocol == 3 { b'%' } else { b'*' };
    let count = |pairs: usize| if protocol == 3 { pairs } else { pairs * 2 };
    bulk(part.as_bytes(), replies)?;
    write_integer(sign, count(2) as i64, replies);
    for text in ["type", kind, "spec"] {
        bulk(text.as_bytes(), replies)?;
    }
    write_integer(sign, count(values.len()) as i64, replies);
    for (name, value) in values {
        bulk(name.as_bytes(), replies)?;
        match value.parse::<i64>() {
            Ok(number) => write_integer(b':', number, replies),
            Err(_) => bulk(value.as_bytes(), replies)?,
        }
    }
    Some(())
}

fn write_places(text: &str, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let (text, note) = text.split_once('!').unwrap_or((text, ""));
    let note = note.parse::<usize>().ok().and_then(|note| NOTES.get(note));
    let (flags, places) = text.split_once('@')?;
    let (start, found) = places.split_once('/').unwrap_or((places, "0:1:0"));
    let parts = 3 + usize::from(note.is_some());
    match protocol {
        3 => write_integer(b'%', parts as i64, replies),
        _ => write_integer(b'*', parts as i64 * 2, replies),
    }
    if let Some(note) = note {
        bulk(b"notes", replies)?;
        bulk(note.as_bytes(), replies)?;
    }
    bulk(b"flags", replies)?;
    write_flags(set_kind(protocol), "", flags, '+', replies);
    if start == "?" {
        write_part("begin_search", "unknown", &[], protocol, replies)?;
        return write_part("find_keys", "unknown", &[], protocol, replies);
    }
    let begin = "begin_search";
    match start.split_once(':') {
        Some((word, from)) => {
            let values = [("keyword", word), ("startfrom", from)];
            write_part(begin, "keyword", &values, protocol, replies)?
        }
        None => write_part(begin, "index", &[("index", start)], protocol, replies)?,
    }
    let (kind, names, numbers) = match found.strip_prefix("keys:") {
        Some(numbers) => ("keynum", ["keynumidx", "firstkey", "keystep"], numbers),
        None => ("range", ["lastkey", "keystep", "limit"], found),
    };
    let values: Vec<_> = names.into_iter().zip(numbers.split(':')).collect();
    write_part("find_keys", kind, &values, protocol, replies)
}

fn write_tips(name: &str, kind: char, replies: &mut Vec<u8>) -> Option<()> {
    let tips = KNOWN_TIPS.get(name).copied().unwrap_or_default();
    let tips: Vec<_> = tips.split_whitespace().collect();
    bulks(kind, tips.len(), tips.iter(), replies)
}

fn read_group(line: &'static str) -> Option<(Group, &'static str)> {
    let mut parts = line.splitn(4, '|');
    let group = [parts.next()?, parts.next()?, parts.next()?];
    Some((group, parts.next()?))
}

fn list_subcommands(command: &str) -> Vec<Subcommand> {
    let groups = SUBCOMMANDS.lines().filter_map(read_group);
    let groups = groups.filter_map(|(group, names)| Some((group, names.split_once(' ')?)));
    let groups = groups.filter(|(_, (known, _))| *known == command);
    let words =
        groups.flat_map(|(group, (_, words))| words.split(' ').map(move |word| (group, word)));
    let found = words.filter_map(|(group, word)| {
        let (name, length) = word.split_once(':')?;
        Some((format!("{command}|{name}"), length.parse().ok()?, group))
    });
    let mut found: Vec<_> = found.collect();
    found.sort_unstable();
    found
}

pub fn find_subcommand(name: &str) -> Option<&'static Subcommand> {
    let (command, _) = name.split_once('|')?;
    let mut known = KNOWN_SUBCOMMANDS.get(command)?.iter();
    known.find(|(known, ..)| known == name)
}

pub fn has_flag(name: &str, wanted: &str) -> bool {
    find_group(name).is_some_and(|[flags, ..]| flags.split(' ').any(|flag| flag == wanted))
}

pub fn find_group(name: &str) -> Option<&'static Group> {
    let subcommand = find_subcommand(name).map(|(.., group)| group);
    subcommand.or_else(|| KNOWN_GROUPS.get(name))
}

pub fn find_name(name: &str) -> Option<&'static str> {
    let command = KNOWN_GROUPS.get_key_value(name).map(|(name, _)| *name);
    command.or_else(|| find_subcommand(name).map(|(name, ..)| name.as_str()))
}

pub fn list_names() -> impl Iterator<Item = (&'static str, Group)> {
    let commands = KNOWN_GROUPS.iter().map(|(name, group)| (*name, *group));
    let subcommands = KNOWN_SUBCOMMANDS.values().flatten();
    commands.chain(subcommands.map(|(name, _, group)| (name.as_str(), *group)))
}

pub fn find_key_flags(name: &str) -> Option<[&'static str; 2]> {
    let places = match find_subcommand(name) {
        Some((_, _, [.., places])) => places,
        None => KNOWN_GROUPS.get(name)?[2],
    };
    let places = Some(places).filter(|places| !places.is_empty())?;
    let mut flags = places.split(' ').map(|place| place.split('@').next());
    let first = flags.next()??;
    Some([first, flags.next_back().flatten().unwrap_or(first)])
}

fn write_key(key: &[u8], flags: &str, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let flags = flags.replace("+variable_flags", "");
    let flags = flags.trim_end_matches("+incomplete");
    replies.extend(b"*2\r\n");
    bulk(key, replies)?;
    write_flags(set_kind(protocol), "", flags, '+', replies);
    Some(())
}

pub fn write_keys(
    name: &str,
    changed: Option<&'static str>,
    keys: &[&Key],
    protocol: i64,
    replies: &mut Vec<u8>,
) -> Option<()> {
    write_integer(b'*', keys.len() as i64, replies);
    let [first, others] = changed
        .map(|flags| [flags; 2])
        .or_else(|| find_key_flags(name))?;
    for (number, key) in keys.iter().enumerate() {
        let flags = if number == 0 { first } else { others };
        write_key(key, flags, protocol, replies)?;
    }
    Some(())
}

pub fn subcommand_names(command: &str) -> Vec<&'static str> {
    let known = KNOWN_SUBCOMMANDS.get(command).into_iter().flatten();
    known.map(|(name, ..)| name.as_str()).collect()
}

pub fn categories(command: &str) -> Option<&'static str> {
    KNOWN_GROUPS
        .get(command)
        .map(|[_, categories, _]| *categories)
}

fn write_entry(
    name: &str,
    [length, first, last, step]: [i64; 4],
    [flags, categories, places]: Group,
    protocol: i64,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let kind = set_kind(protocol);
    replies.extend(b"*10\r\n");
    bulk(name.as_bytes(), replies)?;
    write_integer(b':', length, replies);
    write_flags(kind, "", flags, ' ', replies);
    for number in [first, last, step] {
        write_integer(b':', number, replies);
    }
    write_flags(kind, "@", categories, ' ', replies);
    write_tips(name, kind, replies)?;
    let count = places.split_whitespace().count();
    write_integer(kind as u8, count as i64, replies);
    for places in places.split_whitespace() {
        write_places(places, protocol, replies)?;
    }
    Some(())
}

pub fn write_subcommand(
    (name, length, group): &Subcommand,
    protocol: i64,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let step = i64::from(!group[2].is_empty());
    let numbers = [*length, 2 * step, 2 * step, step];
    write_entry(name, numbers, *group, protocol, replies)?;
    replies.extend(b"*0\r\n");
    Some(())
}

fn describe(name: &str, numbers: [i64; 4], protocol: i64) -> Option<Vec<u8>> {
    let mut entry = Vec::new();
    write_entry(
        name,
        numbers,
        *KNOWN_GROUPS.get(name)?,
        protocol,
        &mut entry,
    )?;
    let subcommands = KNOWN_SUBCOMMANDS.get(name).map_or(&[][..], |known| known);
    write_integer(b'*', subcommands.len() as i64, &mut entry);
    for subcommand in subcommands {
        write_subcommand(subcommand, protocol, &mut entry)?;
    }
    entry.shrink_to_fit();
    Some(entry)
}

pub fn write(name: &str, numbers: [i64; 4], protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let key = (protocol, name.to_string());
    let mut written = hold(&WRITTEN);
    if !written.contains_key(&key) {
        written.insert(key.clone(), describe(name, numbers, protocol)?);
    }
    replies.extend_from_slice(written.get(&key)?);
    Some(())
}
