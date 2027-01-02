use std::collections::HashMap;
use std::sync::LazyLock;

use crate::commands::{self, NAMES};
use crate::summaries::SUMMARIES;
use crate::{Key, bulk, descriptions, set_kind, write_integer};

type Texts = HashMap<&'static str, &'static str>;

static KNOWN_SUMMARIES: LazyLock<HashMap<&str, [&str; 2]>> = LazyLock::new(read_summaries);
static KNOWN_ARGUMENTS: LazyLock<Texts> = LazyLock::new(|| read_names(ARGUMENTS, " = "));
static KNOWN_GROUPS: LazyLock<Texts> = LazyLock::new(|| read_names(GROUPS, ": "));

const CATEGORIES: [(&str, &str); 15] = [
    ("pathhash", "pathhash"),
    ("geo", "geo"),
    ("stream", "stream"),
    ("hyperloglog", "hyperloglog"),
    ("scripting", "scripting"),
    ("transaction", "transactions"),
    ("pubsub", "pubsub"),
    ("bitmap", "bitmap"),
    ("hash", "hash"),
    ("sortedset", "sorted-set"),
    ("set", "set"),
    ("list", "list"),
    ("string", "string"),
    ("keyspace", "generic"),
    ("connection", "connection"),
];

const GROUPS: &str = "\
    server: command dbsize flushall flushdb restore-asking swapdb\n\
    cluster: asking cluster clusterscan readonly readwrite\n\
    generic: object sort sort_ro wait waitaof\n\
    connection: client\n\
    pubsub: pubsub\n\
    scripting: function script\n\
    stream: xgroup xinfo";

const SHARED: [(&str, &str); 14] = [
    ("{fields}", "FIELDS:fields(#numfields &field)"),
    ("{pairs}", "FIELDS:fields(#numfields &pair(field value))"),
    ("{order}", "?condition[NX|existing(?XX ?comparison[GT|LT])]"),
    (
        "{ends}",
        "EX:#seconds|PX:#milliseconds|EXAT:^unix-time-seconds|PXAT:^unix-time-milliseconds",
    ),
    ("{one}", "?condition[NX|XX]"),
    ("{fields-one}", "?field-condition[FNX|FXX]"),
    (
        "{trim}",
        "strategy[MAXLEN|MINID] ?exactness[=:!exact|~:!almost] threshold ?LIMIT:#count",
    ),
    (
        "{old}",
        "?references[KEEPREF|DELREF|ACKED] IDS:ids(#numids &id)",
    ),
    ("{found}", "?order[ASC|DESC] ?limit(COUNT:#count ?ANY)"),
    ("{shown}", "?WITHCOORD ?WITHDIST ?WITHHASH"),
    ("{slice}", "range(#offset #count)"),
    (
        "{area}",
        "?center[FROMMEMBER:member|FROMLONLAT:place(%longitude %latitude)] \
         shape[circle(BYRADIUS:%radius {unit})|box(BYBOX:%width %height {unit})\
         |polygon(BYPOLYGON:#corners &corner(%longitude %latitude))]",
    ),
    ("{unit}", "unit[M|KM|FT|MI]"),
    (
        "{clients}",
        "?TYPE:type[NORMAL|MASTER|REPLICA|PUBSUB] ?&ID:#client-id ?USER:username ?ADDR:address \
         ?LADDR:own-address ?SKIPME:skip-me[YES|NO] ?MAXAGE:#seconds ?NAME:name \
         ?IDLE:#idle-seconds ?FLAGS:flags ?LIB-NAME:library ?LIB-VER:version ?DB:#database ?IP:ip \
         ?NOT-TYPE:other-type[NORMAL|MASTER|REPLICA|PUBSUB] ?&NOT-ID:#other-id \
         ?NOT-USER:other-user ?NOT-ADDR:other-address ?NOT-LADDR:other-own-address \
         ?NOT-NAME:other-name ?NOT-FLAGS:other-flags ?NOT-LIB-NAME:other-library \
         ?NOT-LIB-VER:other-version ?NOT-DB:#other-database ?NOT-IP:other-ip",
    ),
];

const ARGUMENTS: &str = "\
    @key = decr dump expiretime get getdel hgetall hkeys hlen hvals incr llen object|encoding \
        object|freq object|idletime object|refcount persist pexpiretime pttl scard smembers \
        strlen ttl type xinfo|groups xlen zcard\n\
    &@key = del exists mget pfcount sdiff sinter sunion touch unlink watch\n\
    @key value = append getset setnx\n\
    @key #seconds value = setex\n\
    @key #milliseconds value = psetex\n\
    @source @@destination ?DB:#destination-db ?REPLACE = copy\n\
    @key #seconds {order} = expire\n\
    @key #milliseconds {order} = pexpire\n\
    @key ^unix-time-seconds {order} = expireat\n\
    @key ^unix-time-milliseconds {order} = pexpireat\n\
    ~pattern = keys\n\
    host #port key-or-empty #destination-db #timeout ?COPY ?REPLACE \
        ?credentials[AUTH:password|AUTH2:login(username password)] ?&KEYS:@@key = migrate\n\
    @key #database ?REPLACE = move\n\
    @key @@new-key = rename renamenx\n\
    @key #ttl payload ?REPLACE ?ABSTTL ?eviction[IDLETIME:#seconds|FREQ:#frequency] = restore \
        restore-asking\n\
    #cursor ?MATCH:~pattern ?COUNT:#count ?TYPE:type = scan\n\
    cursor ?MATCH:~pattern ?COUNT:#count ?TYPE:type ?SLOT:#slot = clusterscan\n\
    @key #cursor ?MATCH:~pattern ?COUNT:#count = sscan\n\
    @key #cursor ?MATCH:~pattern ?COUNT:#count ?NOSCORES = zscan\n\
    @key #cursor ?MATCH:~pattern ?COUNT:#count ?NOVALUES = hscan\n\
    @key ?BY:~@@weight-pattern ?LIMIT:{slice} ?+GET:~@@get-pattern ?order[ASC|DESC] ?ALPHA \
        ?STORE:@@@destination = sort\n\
    @key ?BY:~@@weight-pattern ?LIMIT:{slice} ?+GET:~@@get-pattern ?order[ASC|DESC] ?ALPHA = \
        sort_ro\n\
    #first-db #second-db = swapdb\n\
    #numreplicas #timeout = wait\n\
    #numlocal #numreplicas #timeout = waitaof\n\
    @key ?range(#start ?until(#end ?unit[BYTE|BIT])) = bitcount\n\
    @key #bit ?range(#start ?until(#end ?unit[BYTE|BIT])) = bitpos\n\
    @key ?&operation[GET:get(encoding #offset)|write(?OVERFLOW:overflow[WRAP|SAT|FAIL] \
        change[SET:set(encoding #offset #value)|INCRBY:add(encoding #offset #increment)])] = \
        bitfield\n\
    @key ?+GET:get(encoding #offset) = bitfield_ro\n\
    operation[AND|OR|XOR|NOT] @destination &@@key = bitop\n\
    @key #offset = getbit\n\
    @key #offset #bit = setbit\n\
    @key #offset value = setrange\n\
    @key #start #end = getrange substr\n\
    @key #decrement = decrby\n\
    @key #increment = incrby\n\
    @key %increment = incrbyfloat\n\
    @key ?expiration[{ends}|PERSIST] = getex\n\
    @key {one} ?expiration[{ends}|PERSIST] ?ENX ?increment[BYINT:#integer|BYFLOAT:%float] \
        ?LBOUND:lower-bound ?UBOUND:upper-bound ?SATURATE = increx\n\
    @key ?condition[IFEQ:equal-value|IFNE:other-value] = delex\n\
    @key value = delifeq\n\
    @key value ?condition[NX|XX|IFEQ:equal-value|IFNE:other-value] ?GET \
        ?expiration[{ends}|KEEPTTL] = set\n\
    @first-key @second-key ?output[LEN|IDX] ?MINMATCHLEN:#least-length ?WITHMATCHLEN = lcs\n\
    &pair(@key value) = mset msetnx\n\
    #numkeys &pair(@key value) {one} ?expiration[{ends}|KEEPTTL] = msetex\n\
    @key ?&element = pfadd\n\
    subcommand @key = pfdebug\n\
    @destination ?&@@source = pfmerge\n\
    @key &field = hdel hmget\n\
    @key field = hexists hget hstrlen\n\
    @key #seconds {order} {fields} = hexpire\n\
    @key #milliseconds {order} {fields} = hpexpire\n\
    @key ^unix-time-seconds {order} {fields} = hexpireat\n\
    @key ^unix-time-milliseconds {order} {fields} = hpexpireat\n\
    @key {fields} = hexpiretime hgetdel hpersist hpexpiretime hpttl httl\n\
    @key ?expiration[{ends}|PERSIST] {fields} = hgetex\n\
    @key field #increment = hincrby\n\
    @key field %increment = hincrbyfloat\n\
    @key &pair(field value) = hmset hset\n\
    @key field value = hsetnx\n\
    @key ?sample(#count ?WITHVALUES) = hrandfield\n\
    @key {one} {fields-one} ?expiration[{ends}|KEEPTTL] {pairs} = hsetex\n\
    @key path ?&field = phdel\n\
    @key path &field = phget\n\
    @key path = phgetall phpathexists\n\
    @key &entry(path {fields}) = phmget\n\
    @key &entry(path {pairs}) = phmset\n\
    @key ?PREFIX:prefix = phpathcount\n\
    @key path ?WITHSUBPATHS = phpathdel\n\
    @key cursor ?PREFIX:prefix ?COUNT:#count = phpathscan\n\
    @key path ?LENGTHS ?output[WITHVALUES|{fields}] ?COUNT:#count ?MAXPATHLEN:#length \
        ?EXCLUDESELF = phprefixes\n\
    @key path #cursor ?MATCH:~pattern ?COUNT:#count = phscan\n\
    @key path {fields-one} {pairs} = phset\n\
    @key #index = lindex\n\
    @key place[BEFORE|AFTER] pivot element = linsert\n\
    @source @@destination from[LEFT|RIGHT] to[LEFT|RIGHT] = lmove\n\
    @source @@destination from[LEFT|RIGHT] to[LEFT|RIGHT] %timeout = blmove\n\
    #numkeys &@key end[LEFT|RIGHT] ?COUNT:#count = lmpop\n\
    %timeout #numkeys &@key end[LEFT|RIGHT] ?COUNT:#count = blmpop\n\
    &@key %timeout = blpop brpop bzpopmax bzpopmin\n\
    @source @@destination = rpoplpush\n\
    @source @@destination %timeout = brpoplpush\n\
    @key ?#count = lpop rpop spop srandmember zpopmax zpopmin\n\
    @key element ?RANK:#rank ?COUNT:#count ?MAXLEN:#most-compared = lpos\n\
    @key &element = lpush lpushx rpush rpushx\n\
    @key #start #stop = lrange ltrim zremrangebyrank\n\
    @key #count element = lrem\n\
    @key #index element = lset\n\
    @key &member = sadd smismember srem zmscore zrem\n\
    @destination &@@key = sdiffstore sinterstore sunionstore\n\
    #numkeys &@key ?LIMIT:#limit = sintercard zintercard\n\
    @key member = zscore\n\
    @key member ?XX = sismember\n\
    @source @@destination member = smove\n\
    @key {order} ?CH ?INCR &entry(%score member) = zadd\n\
    @key min max = zcount zlexcount zremrangebylex zremrangebyscore\n\
    #numkeys &@key ?WITHSCORES = zdiff\n\
    @destination #numkeys &@@key = zdiffstore\n\
    @key %increment member = zincrby\n\
    #numkeys &@key ?&WEIGHTS:%weight ?AGGREGATE:aggregate[SUM|MIN|MAX] ?WITHSCORES = zinter \
        zunion\n\
    @destination #numkeys &@@key ?&WEIGHTS:%weight ?AGGREGATE:aggregate[SUM|MIN|MAX] = \
        zinterstore zunionstore\n\
    #numkeys &@key end[MIN|MAX] ?COUNT:#count = zmpop\n\
    %timeout #numkeys &@key end[MIN|MAX] ?COUNT:#count = bzmpop\n\
    @key ?sample(#count ?WITHSCORES) = zrandmember\n\
    @key start stop ?by[BYSCORE|BYLEX] ?REV ?LIMIT:{slice} ?WITHSCORES ?XX = zrange\n\
    @destination @@source min max ?by[BYSCORE|BYLEX] ?REV ?LIMIT:{slice} = zrangestore\n\
    @key min max ?LIMIT:{slice} ?XX = zrangebylex\n\
    @key min max ?WITHSCORES ?XX ?LIMIT:{slice} = zrangebyscore\n\
    @key max min ?LIMIT:{slice} ?XX = zrevrangebylex\n\
    @key max min ?WITHSCORES ?XX ?LIMIT:{slice} = zrevrangebyscore\n\
    @key #start #stop ?WITHSCORES ?XX = zrevrange\n\
    @key member ?WITHSCORE = zrank zrevrank\n\
    @key {one} ?CH &place(%longitude %latitude member) = geoadd\n\
    @key member other-member ?{unit} = geodist\n\
    @key ?&member = geohash geopos\n\
    @key %longitude %latitude %radius {unit} {shown} {found} \
        ?store[STORE:@@destination|STOREDIST:@@@distances] = georadius\n\
    @key %longitude %latitude %radius {unit} {shown} {found} = georadius_ro\n\
    @key member %radius {unit} {shown} {found} \
        ?store[STORE:@@destination|STOREDIST:@@@distances] = georadiusbymember\n\
    @key member %radius {unit} {shown} {found} = georadiusbymember_ro\n\
    @key {area} {found} {shown} = geosearch\n\
    @destination @@source {area} {found} ?STOREDIST = geosearchstore\n\
    @key group &id = xack\n\
    @key group {old} = xackdel\n\
    @key {old} = xdelex\n\
    @key ?NOMKSTREAM ?trim({trim}) id-choice[*:!new-id|id] &pair(field value) = xadd\n\
    @key trim({trim}) = xtrim\n\
    @key group consumer #least-idle start ?COUNT:#count ?JUSTID = xautoclaim\n\
    @key group consumer #least-idle &id ?IDLE:#milliseconds ?TIME:^unix-time-milliseconds \
        ?RETRYCOUNT:#count ?FORCE ?JUSTID ?LASTID:last-id = xclaim\n\
    @key &id = xdel\n\
    @key group ?range(?IDLE:#least-idle start end #count ?consumer) = xpending\n\
    @key start end ?COUNT:#count = xrange\n\
    @key end start ?COUNT:#count = xrevrange\n\
    ?COUNT:#count ?BLOCK:#milliseconds STREAMS:streams(&@key &id) = xread\n\
    GROUP:reader(group consumer) ?COUNT:#count ?BLOCK:#milliseconds ?NOACK \
        STREAMS:streams(&@key &id) = xreadgroup\n\
    @key last-id ?ENTRIESADDED:#entries ?MAXDELETEDID:deleted-id = xsetid\n\
    @key group id-choice[id|$:!last-id] ?MKSTREAM ?ENTRIESREAD:#entries = xgroup|create\n\
    @key group consumer = xgroup|createconsumer xgroup|delconsumer\n\
    @key group = xgroup|destroy xinfo|consumers\n\
    @key group id-choice[id|$:!last-id] ?ENTRIESREAD:#entries = xgroup|setid\n\
    @key ?whole(FULL ?COUNT:#count) = xinfo|stream\n\
    ?username password = auth\n\
    ?version(#protocol ?AUTH:login(username password) ?SETNAME:name) = hello\n\
    message = echo\n\
    ?message = ping\n\
    #database = select\n\
    ?category = acl|cat\n\
    &rolename = acl|delrole\n\
    &username = acl|deluser\n\
    username command ?&arg = acl|dryrun\n\
    ?#bits = acl|genpass\n\
    rolename = acl|getrole\n\
    username = acl|getuser\n\
    ?operation[#count|RESET] = acl|log\n\
    rolename ?&rule = acl|setrole\n\
    username ?&rule = acl|setuser\n\
    choice[address|filters({clients})] = client|kill\n\
    {clients} = client|list\n\
    setting[ON|OFF] = client|no-evict client|no-touch\n\
    #timeout ?held[WRITE|ALL] = client|pause\n\
    detail[LIB-NAME:library|LIB-VER:version] = client|setinfo\n\
    name = client|setname\n\
    mode[YES|NO] = client|caching\n\
    status[ON|OFF] ?REDIRECT:#client-id ?+PREFIX:prefix ?BCAST ?OPTIN ?OPTOUT ?NOLOOP = \
        client|tracking\n\
    channel message = publish\n\
    shardchannel message = spublish\n\
    &~pattern = psubscribe\n\
    ?&~pattern = punsubscribe\n\
    &channel = subscribe\n\
    ?&channel = pubsub|numsub unsubscribe\n\
    &shardchannel = ssubscribe\n\
    ?&shardchannel = pubsub|shardnumsub sunsubscribe\n\
    ?~pattern = pubsub|channels pubsub|shardchannels\n\
    script #numkeys ?&@key ?&argument = eval eval_ro\n\
    hash #numkeys ?&@key ?&argument = evalsha evalsha_ro\n\
    function #numkeys ?&@key ?&argument = fcall fcall_ro\n\
    library = function|delete\n\
    ?mode[ASYNC|SYNC] = flushall flushdb function|flush script|flush\n\
    ?LIBRARYNAME:library-pattern ?WITHCODE = function|list\n\
    ?REPLACE code = function|load\n\
    payload ?policy[FLUSH|APPEND|REPLACE] = function|restore\n\
    &hash = script|exists\n\
    script = script|load\n\
    hash = script|show\n\
    ?choice[SCHEDULE|CANCEL] = bgsave\n\
    ?&command = command|docs command|info latency|histogram\n\
    command ?&argument = command|getkeys\n\
    #count type[SLOW|LARGE-REQUEST|LARGE-REPLY] = commandlog|get\n\
    type[SLOW|LARGE-REQUEST|LARGE-REPLY] = commandlog|len commandlog|reset\n\
    &setting-pattern = config|get config|info\n\
    &pair(setting value) = config|set\n\
    ?TO:target(host #port ?FORCE) ?ABORT ?TIMEOUT:#milliseconds = failover\n\
    ?&section = info\n\
    event = latency|history\n\
    ?&event = latency|reset\n\
    ?VERSION:#version = lolwut\n\
    @key ?SAMPLES:#count = memory|usage\n\
    primary[address(host #port)|none(NO ONE)] = replicaof slaveof\n\
    ?choice[stop(?save[NOSAVE|SAVE] ?NOW ?FORCE ?SAFE ?FAILOVER)|ABORT] = shutdown\n\
    ?#count = slowlog|get\n\
    &#slot = cluster|addslots cluster|delslots\n\
    &range(#start-slot #end-slot) = cluster|addslotsrange cluster|delslotsrange\n\
    node-id = cluster|count-failure-reports cluster|forget cluster|replicas cluster|slaves\n\
    #slot = cluster|countkeysinslot\n\
    ?way[FORCE|TAKEOVER] = cluster|failover\n\
    #slot ?mode[ASYNC|SYNC] = cluster|flushslot\n\
    #slot #count = cluster|getkeysinslot\n\
    key = cluster|keyslot\n\
    ip #port ?#bus-port = cluster|meet\n\
    &move(SLOTSRANGE &range(#start-slot #end-slot) NODE:node-id) = cluster|migrateslots\n\
    primary[node-id|none(NO ONE)] = cluster|replicate\n\
    ?way[HARD|SOFT] = cluster|reset\n\
    #epoch = cluster|set-config-epoch\n\
    #slot state[IMPORTING:node-id|MIGRATING:node-id|NODE:node-id|STABLE] = cluster|setslot\n\
    choice[SLOTSRANGE:range(#start-slot #end-slot)|ORDERBY:ranking(metric ?LIMIT:#limit \
        ?order[ASC|DESC])] = cluster|slot-stats\n\
    ?&condition[IFEQ:equal(@key value)|IFNE:other(@key value)|NX:@missing-key|XX:@present-key] \
        = exec";

struct Entry {
    count: i64,
    bytes: Vec<u8>,
}

impl Entry {
    fn new() -> Self {
        let bytes = Vec::new();
        Self { count: 0, bytes }
    }

    fn start(&mut self, name: &str) -> Option<&mut Vec<u8>> {
        self.count += 1;
        bulk(name.as_bytes(), &mut self.bytes)?;
        Some(&mut self.bytes)
    }

    fn add(&mut self, name: &str, text: &str) -> Option<()> {
        bulk(text.as_bytes(), self.start(name)?)
    }

    fn finish(self, protocol: i64, replies: &mut Vec<u8>) {
        match protocol {
            3 => write_integer(b'%', self.count, replies),
            _ => write_integer(b'*', self.count * 2, replies),
        }
        replies.extend(self.bytes);
    }
}

fn read_names(text: &'static str, separator: &str) -> Texts {
    let lines = text.lines().filter_map(|line| line.split_once(separator));
    let named = lines.flat_map(|(start, end)| end.split(' ').map(move |name| (name, start)));
    named.collect()
}

fn read_summaries() -> HashMap<&'static str, [&'static str; 2]> {
    let lines = SUMMARIES.lines().filter_map(|line| {
        let (name, rest) = line.split_once(' ')?;
        Some((name, rest.split_once(' ')?.into()))
    });
    lines.collect()
}

fn split(text: &str, separator: char) -> Vec<&str> {
    let mut depth = 0;
    let parts = text.split(|letter| {
        match letter {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            _ => {}
        }
        depth == 0 && letter == separator
    });
    parts.filter(|part| !part.is_empty()).collect()
}

fn write_all(parts: &[&str], protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    write_integer(b'*', parts.len() as i64, replies);
    parts
        .iter()
        .try_for_each(|part| write_argument(part, protocol, replies))
}

fn find_kind(name: &str) -> &'static str {
    match name.as_bytes() {
        [b'#', ..] => "integer",
        [b'%', ..] => "double",
        [b'^', ..] => "unix-time",
        [b'~', ..] => "pattern",
        [b'@', ..] => "key",
        [b'!' | b'A'..=b'Z', ..] => "pure-token",
        _ => "string",
    }
}

fn write_marks(marks: &str, protocol: i64, entry: &mut Entry) -> Option<()> {
    let known: [(char, &[&str]); 3] = [
        ('?', &["optional"]),
        ('&', &["multiple"]),
        ('+', &["multiple", "multiple_token"]),
    ];
    let found = known.iter().filter(|(mark, _)| marks.contains(*mark));
    let flags: Vec<_> = found.flat_map(|(_, flags)| *flags).collect();
    let replies = entry.start("flags")?;
    write_integer(set_kind(protocol) as u8, flags.len() as i64, replies);
    for flag in flags {
        replies.extend([b"+", flag.as_bytes(), b"\r\n"].concat());
    }
    Some(())
}

fn write_leaf(name: &str, token: &str, entry: &mut Entry) -> Option<()> {
    let kind = find_kind(name);
    let plain = name.trim_start_matches(['#', '%', '^', '~', '@', '!']);
    let shown = plain.to_ascii_lowercase();
    entry.add("name", &shown)?;
    entry.add("type", kind)?;
    entry.add("display_text", &shown)?;
    let places = name.matches('@').count() as i64;
    if places > 0 {
        write_integer(b':', places - 1, entry.start("key_spec_index")?);
    }
    match (kind, token) {
        ("pure-token", "") => entry.add("token", plain),
        (_, "") => Some(()),
        _ => entry.add("token", token),
    }
}

fn write_group(name: &str, kind: &str, token: &str, entry: &mut Entry) -> Option<()> {
    entry.add("name", name)?;
    entry.add("type", kind)?;
    match token {
        "" => Some(()),
        _ => entry.add("token", token),
    }
}

fn write_argument(text: &str, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let plain = text.trim_start_matches(['?', '&', '+']);
    let marks = &text[..text.len() - plain.len()];
    let (start, inner) = plain.split_at(plain.find(['(', '[']).unwrap_or(plain.len()));
    let (token, name) = start.split_once(':').unwrap_or(("", start));
    let mut entry = Entry::new();
    let (kind, separator) = match inner.starts_with('(') {
        true => ("block", ' '),
        false => ("oneof", '|'),
    };
    match inner {
        "" => write_leaf(name, token, &mut entry)?,
        _ => write_group(name, kind, token, &mut entry)?,
    }
    if !marks.is_empty() {
        write_marks(marks, protocol, &mut entry)?;
    }
    if !inner.is_empty() {
        let parts = split(&inner[1..inner.len() - 1], separator);
        write_all(&parts, protocol, entry.start("arguments")?)?;
    }
    entry.finish(protocol, replies);
    Some(())
}

fn find_group(name: &str) -> &'static str {
    let (name, _) = name.split_once('|').unwrap_or((name, ""));
    let named = KNOWN_GROUPS.get(name).copied();
    let categories = descriptions::categories(name).unwrap_or_default();
    let mut known = CATEGORIES.iter();
    let found = known.find(|(category, _)| categories.split(' ').any(|one| one == *category));
    named.or(found.map(|(_, group)| *group)).unwrap_or("server")
}

fn write_subcommands(name: &str, protocol: i64, entry: &mut Entry) -> Option<()> {
    let names = descriptions::subcommand_names(name);
    if names.is_empty() {
        return Some(());
    }
    let mut all = Entry::new();
    for name in names {
        write_entry(name, protocol, all.start(name)?)?;
    }
    all.finish(protocol, entry.start("subcommands")?);
    Some(())
}

fn write_entry(name: &str, protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    let mut entry = Entry::new();
    let [since, summary] = KNOWN_SUMMARIES.get(name)?;
    entry.add("summary", summary)?;
    entry.add("since", since)?;
    entry.add("group", find_group(name))?;
    if let Some(arguments) = KNOWN_ARGUMENTS.get(name) {
        let shared = SHARED.iter();
        let text = shared.fold(arguments.to_string(), |text, (short, long)| {
            text.replace(short, long)
        });
        write_all(&split(&text, ' '), protocol, entry.start("arguments")?)?;
    }
    write_subcommands(name, protocol, &mut entry)?;
    entry.finish(protocol, replies);
    Some(())
}

fn is_known(name: &str) -> bool {
    commands::find(name.to_ascii_uppercase().as_bytes()).is_some()
        || descriptions::find_subcommand(name).is_some()
}

fn write_named<'a>(
    names: impl Iterator<Item = &'a [u8]>,
    protocol: i64,
    replies: &mut Vec<u8>,
) -> Option<()> {
    let mut all = Entry::new();
    let names = names.map(|name| String::from_utf8_lossy(name).to_ascii_lowercase());
    for name in names.filter(|name| is_known(name)) {
        write_entry(&name, protocol, all.start(&name)?)?;
    }
    all.finish(protocol, replies);
    Some(())
}

pub fn write(names: &[Key], protocol: i64, replies: &mut Vec<u8>) -> Option<()> {
    match names {
        [] => write_named(NAMES.iter().copied(), protocol, replies),
        _ => write_named(names.iter().map(|name| &**name), protocol, replies),
    }
}
