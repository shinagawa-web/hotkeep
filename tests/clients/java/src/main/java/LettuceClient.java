import io.lettuce.core.Consumer;
import io.lettuce.core.ExpireArgs;
import io.lettuce.core.GeoArgs;
import io.lettuce.core.GetExArgs;
import io.lettuce.core.LMPopArgs;
import io.lettuce.core.LMoveArgs;
import io.lettuce.core.LPosArgs;
import io.lettuce.core.Limit;
import io.lettuce.core.Range;
import io.lettuce.core.RedisClient;
import io.lettuce.core.RedisURI;
import io.lettuce.core.ScanArgs;
import io.lettuce.core.ScanIterator;
import io.lettuce.core.ScriptOutputType;
import io.lettuce.core.SetArgs;
import io.lettuce.core.SortArgs;
import io.lettuce.core.XAddArgs;
import io.lettuce.core.XReadArgs;
import io.lettuce.core.ZAddArgs;
import io.lettuce.core.ZPopArgs;
import io.lettuce.core.ZStoreArgs;
import io.lettuce.core.api.sync.RedisCommands;
import io.lettuce.core.codec.StringCodec;
import io.lettuce.core.output.NestedMultiOutput;
import io.lettuce.core.protocol.CommandArgs;
import io.lettuce.core.protocol.ProtocolKeyword;
import io.lettuce.core.pubsub.RedisPubSubAdapter;
import java.time.Duration;
import java.util.Arrays;
import java.util.Map;
import java.util.TreeMap;
import java.util.TreeSet;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;

class LettuceClient extends Output {
    record Name(String name) implements ProtocolKeyword {
        public byte[] getBytes() {
            return name.getBytes();
        }
    }

    static RedisCommands<String, String> connect(int port, String password, int database, String name) {
        var uri = RedisURI.builder().withHost("127.0.0.1").withPort(port).withDatabase(database);
        uri.withTimeout(Duration.ofSeconds(4));
        if (name != null) {
            uri.withClientName(name);
        }
        if (password != null) {
            uri.withPassword(password.toCharArray());
        }
        return RedisClient.create(uri.build()).connect().sync();
    }

    static Object subscribe(RedisCommands<String, String> r) throws Exception {
        var found = new CompletableFuture<String>();
        var connection = RedisClient.create("redis://127.0.0.1:6379").connectPubSub();
        connection.addListener(new RedisPubSubAdapter<String, String>() {
            @Override
            public void message(String channel, String text) {
                found.complete(channel + text);
            }
        });
        connection.sync().subscribe("ch");
        r.publish("ch", "hi");
        return found.get(2, TimeUnit.SECONDS);
    }

    static void callMethods(RedisCommands<String, String> r) {
        out("GETDEL", () -> Arrays.asList(r.set("t4", "v"), r.getdel("t4"), r.getdel("t4")));
        out("SETRANGE APPEND STRLEN", () -> Arrays.asList(r.set("t5", "hello"), r.setrange("t5", 1, "XX"), r.append("t5", "!"), r.strlen("t5")));
        out("SETEX PTTL", () -> Arrays.asList(r.setex("t9", 100, "v"), r.pttl("t9") > 0));
        out("empty value", () -> Arrays.asList(r.set("t11", ""), r.get("t11")));
        out("value with spaces", () -> Arrays.asList(r.set("t12", "a b\r\nc"), r.get("t12")));
        out("DEL UNLINK EXISTS", () -> Arrays.asList(r.set("t15", "1"), r.set("t16", "2"), r.exists("t15", "t16"), r.del("t15"), r.unlink("t16")));
        out("RENAMENX TOUCH", () -> Arrays.asList(r.set("t19", "v"), r.renamenx("t19", "t20"), r.touch("t20")));
        out("KEYS", () -> Arrays.asList(new TreeSet<>(r.keys("t1?"))));
        out("OBJECT", () -> Arrays.asList(r.set("t21", "12"), r.objectEncoding("t21")));
        out("HMGET HSETNX", () -> Arrays.asList(r.hset("h1", "a", "1"), r.hsetnx("h1", "a", "2"), r.hmget("h1", "a", "z")));
        out("HGET HEXISTS HLEN HDEL", () -> Arrays.asList(r.hset("h2", "a", "1"), r.hget("h2", "z"), r.hexists("h2", "a"), r.hlen("h2"), r.hdel("h2", "a")));
        out("HKEYS HVALS", () -> Arrays.asList(r.hset("h4", "a", "1"), r.hkeys("h4"), r.hvals("h4")));
        out("HEXPIRE HPERSIST", () -> Arrays.asList(r.hset("h6", "a", "1"), r.hexpire("h6", 100, "a"), r.hpersist("h6", "a")));
        out("HGETDEL", () -> Arrays.asList(r.hset("h7", "a", "1"), r.hgetdel("h7", "a")));
        out("LPUSH LPOP RPOP", () -> Arrays.asList(r.lpush("l1", "a", "b", "c"), r.lpop("l1", 2), r.rpop("l1"), r.rpop("l1")));
        out("LTRIM LLEN", () -> Arrays.asList(r.rpush("l3", "a", "b"), r.ltrim("l3", 0, 0), r.llen("l3")));
        out("SISMEMBER SMISMEMBER", () -> Arrays.asList(r.sadd("s1", "a"), r.sismember("s1", "a"), r.smismember("s1", "a", "z")));
        out("SREM SCARD", () -> Arrays.asList(r.sadd("s2", "a", "b"), r.srem("s2", "a"), r.scard("s2")));
        out("SUNION SDIFF", () -> Arrays.asList(r.sadd("s3", "a", "b"), r.sadd("s4", "b"), new TreeSet<>(r.sunion("s3", "s4")), r.sdiff("s3", "s4")));
        out("SINTERSTORE SINTERCARD", () -> Arrays.asList(r.sinterstore("s5", "s3", "s4"), r.sintercard("s3", "s4")));
        out("SMOVE", () -> Arrays.asList(r.sadd("s6", "a"), r.smove("s6", "s7", "a")));
        out("SPOP SRANDMEMBER", () -> Arrays.asList(r.sadd("s8", "a"), r.srandmember("s8"), r.spop("s8", 5), r.spop("s8")));
        out("ZSCORE ZMSCORE", () -> Arrays.asList(r.zadd("z1", 1.5, "a"), r.zscore("z1", "a"), r.zscore("z1", "z"), r.zmscore("z1", "a", "z")));
        out("ZINCRBY", () -> Arrays.asList(r.zincrby("z2", 1.5, "a")));
        out("ZRANK ZCARD", () -> Arrays.asList(r.zadd("z3", 1, "a"), r.zadd("z3", 2, "b"), r.zadd("z3", 3, "c"), r.zrank("z3", "b"), r.zrank("z3", "z"), r.zcard("z3")));
        out("ZDIFF", () -> Arrays.asList(r.zdiff("z3", "z2")));
        out("PING ECHO", () -> Arrays.asList(r.ping(), r.echo("hi")));
        out("CONFIG", () -> Arrays.asList(r.configGet("maxmemory").keySet()));
        out("BLPOP BRPOP", () -> Arrays.asList(r.rpush("b1", "a", "b"), r.blpop(1, "b1"), r.brpop(1, "b1")));
        out("BZPOPMIN", () -> Arrays.asList(r.zadd("b2", 1, "a"), r.bzpopmin(1, "b2")));
        out("PFADD PFCOUNT", () -> Arrays.asList(r.pfadd("p1", "a", "b"), r.pfcount("p1")));
        out("SET GET", () -> Arrays.asList(r.set("t1", "v"), r.setGet("t1", "w"), r.get("t1")));
        out("SET KEEPTTL PERSIST", () -> Arrays.asList(r.setex("t2", 100, "v"), r.set("t2", "w", SetArgs.Builder.keepttl()), r.persist("t2")));
        out("GETEX", () -> Arrays.asList(r.set("t3", "v"), r.getex("t3", GetExArgs.Builder.ex(100)), r.persist("t3")));
        out("INCRBY DECRBY", () -> Arrays.asList(r.incrby("t6", 5), r.decrby("t6", 2)));
        out("MSETNX", () -> Arrays.asList(r.msetnx(Map.of("t7", "1", "t8", "2")), r.msetnx(Map.of("t7", "1"))));
        out("EXPIRE NX", () -> Arrays.asList(r.set("t13", "v"), r.expire("t13", 100, ExpireArgs.Builder.nx()), r.expire("t13", 100, ExpireArgs.Builder.nx())));
        out("EXPIRETIME", () -> Arrays.asList(r.set("t14", "v"), r.expireat("t14", 4000000000L), r.expiretime("t14")));
        out("COPY TYPE", () -> Arrays.asList(r.set("t17", "v"), r.copy("t17", "t18"), r.type("t18"), r.type("none")));
        out("SORT", () -> Arrays.asList(r.rpush("t22", "3", "1", "2"), r.sort("t22", SortArgs.Builder.limit(0, 2).desc())));
        out("HINCRBY HINCRBYFLOAT", () -> Arrays.asList(r.hincrby("h3", "a", 5), r.hincrbyfloat("h3", "b", 1.5)));
        out("HRANDFIELD", () -> Arrays.asList(r.hset("h5", "a", "1"), r.hrandfieldWithvalues("h5", 1)));
        out("LINDEX LSET LINSERT", () -> Arrays.asList(r.rpush("l2", "a", "c"), r.linsert("l2", true, "c", "b"), r.lset("l2", 0, "x"), r.lindex("l2", 0)));
        out("LMOVE", () -> Arrays.asList(r.rpush("l4", "a"), r.lmove("l4", "l5", LMoveArgs.Builder.leftRight())));
        out("LPOS", () -> Arrays.asList(r.rpush("l6", "a", "b", "a"), r.lpos("l6", "a", LPosArgs.Builder.rank(2))));
        out("LMPOP", () -> Arrays.asList(r.rpush("l7", "a", "b"), r.lmpop(LMPopArgs.Builder.left().count(2), "l7")));
        out("SSCAN", () -> Arrays.asList(new TreeSet<>(r.sscan("s3").getValues())));
        out("ZADD GT CH", () -> Arrays.asList(r.zadd("z1", ZAddArgs.Builder.gt().ch(), 3, "a")));
        out("ZADD INCR", () -> Arrays.asList(r.zaddincr("z1", 2.5, "a")));
        out("ZRANGEBYSCORE ZCOUNT", () -> Arrays.asList(r.zrangebyscoreWithScores("z3", Range.unbounded()), r.zrangebyscore("z3", Range.create(1, 3), Limit.create(0, 1)), r.zcount("z3", Range.create(1, 2))));
        out("ZUNION", () -> Arrays.asList(r.zunionWithScores("z3", "z2")));
        out("ZINTERSTORE", () -> Arrays.asList(r.zinterstore("z4", ZStoreArgs.Builder.weights(2, 3), "z3", "z2"), r.zscore("z4", "a")));
        out("ZRANGESTORE", () -> Arrays.asList(r.zrangestore("z5", "z3", Range.create(0L, -1L))));
        out("ZSCAN", () -> Arrays.asList(r.zscan("z3").getValues()));
        out("ZPOPMIN ZPOPMAX", () -> Arrays.asList(r.zpopmin("z3"), r.zpopmax("z3", 2)));
        out("ZMPOP", () -> Arrays.asList(r.zmpop(ZPopArgs.Builder.min(), "z5")));
        out("ZREM ZREMRANGEBYSCORE", () -> Arrays.asList(r.zadd("z6", 1, "a"), r.zadd("z6", 2, "b"), r.zrem("z6", "a"), r.zremrangebyscore("z6", Range.create(0, 9))));
        out("DBSIZE TIME INFO", () -> Arrays.asList(r.dbsize() > 0, r.time().size(), r.info().contains("used_memory:")));
        out("EVAL", () -> Arrays.asList(r.set("e1", "v"), r.<String>eval(SCRIPT, ScriptOutputType.VALUE, "e1")));
        out("EVALSHA", () -> Arrays.asList(r.<String>evalsha(r.scriptLoad(SCRIPT), ScriptOutputType.VALUE, "e1")));
        out("XADD XRANGE", () -> Arrays.asList(r.xadd("x1", new XAddArgs().id("1-1"), Map.of("a", "1")), r.xrange("x1", Range.create("-", "+"))));
        out("XREADGROUP", () -> Arrays.asList(r.xgroupCreate(XReadArgs.StreamOffset.from("x1", "0"), "g"), r.xreadgroup(Consumer.from("g", "c"), XReadArgs.StreamOffset.lastConsumed("x1"))));
        out("SETBIT BITCOUNT", () -> Arrays.asList(r.setbit("b3", 7, 1), r.bitcount("b3")));
        out("GEOADD GEODIST", () -> Arrays.asList(r.geoadd("g1", 13, 38, "a"), r.geoadd("g1", 15, 37, "b"), r.geodist("g1", "a", "b", GeoArgs.Unit.km)));
        out("SUBSCRIBE PUBLISH", () -> subscribe(r));
    }

    public static void main(String[] args) throws Exception {
        String password = args[0];
        var r = connect(6379, null, 0, null);
        out("set ex nx", () -> Arrays.asList(r.set("m1", "v", SetArgs.Builder.ex(100).nx()), r.set("m1", "w", SetArgs.Builder.nx()), r.get("m1")));
        out("mset mget", () -> Arrays.asList(r.mset(Map.of("m2", "1", "m3", "2")), r.mget("m2", "m3", "zz")));
        out("incrbyfloat", () -> r.incrbyfloat("n1", 1.5));
        out("getrange", () -> r.getrange("m1", 0, 0));
        out("hset hgetall", () -> Arrays.asList(r.hset("m5", Map.of("a", "1", "b", "2")), new TreeMap<>(r.hgetall("m5"))));
        out("rpush lrange", () -> Arrays.asList(r.rpush("m6", "a", "b"), r.lrange("m6", 0, -1)));
        out("lrem", () -> r.lrem("m6", 1, "a"));
        out("sadd smembers", () -> Arrays.asList(r.sadd("m7", "a", "b"), new TreeSet<>(r.smembers("m7"))));
        out("sinter", () -> new TreeSet<>(r.sinter("m7", "m7")));
        out("zadd zrange withscores", () -> Arrays.asList(r.zadd("m8", 1.0, "a", 2.0, "b"), r.zrangeWithScores("m8", 0, -1)));
        out("zrange desc", () -> r.zrevrange("m8", 0, -1));
        out("scan iterate", () -> {var o=new TreeSet<String>();ScanIterator.scan(r, ScanArgs.Builder.matches("m?").limit(1000)).forEachRemaining(o::add);return o;});
        out("hscan iterate", () -> {var o=new TreeSet<String>();ScanIterator.hscan(r, "m5").forEachRemaining(e->o.add(e.getKey()+e.getValue()));return o;});
        out("transaction", () -> {r.multi();r.set("m9", "1");r.incr("m9");return r.exec().stream().toList();});
        out("watch conflict", () -> {r.watch("m9");connect(6379, null, 0, null).set("m9", "5");r.multi();r.incr("m9");var t=r.exec();return t.wasDiscarded()+" "+t.size();});
        out("expireat ttl", () -> Arrays.asList(r.expireat("m1", 4000000000L), r.ttl("m1")>1000));
        out("rename", () -> r.rename("m2", "m2b"));
        out("connect db 1", () -> Arrays.asList(connect(6379, null, 1, null).set("d1", "x"), r.get("d1")));
        out("connect password", () -> connect(6380, password, 0, null).set("a", "b"));
        out("connect password db name", () -> connect(6380, password, 2, "n").set("a", "b"));
        out("connect no password", () -> connect(6380, null, 0, null).get("a"));
        callMethods(r);
        out("flushdb", () -> r.flushdb());

        sendAll((name, arguments) -> {
            var words = new CommandArgs<>(StringCodec.UTF8);
            for (String argument : arguments) {
                words.add(argument);
            }
            return r.dispatch(new Name(name), new NestedMultiOutput<>(StringCodec.UTF8), words);
        });
        System.exit(0);
    }
}
