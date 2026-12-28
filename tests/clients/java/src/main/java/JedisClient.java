import java.util.Arrays;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import java.util.TreeSet;
import redis.clients.jedis.DefaultJedisClientConfig;
import redis.clients.jedis.HostAndPort;
import redis.clients.jedis.Jedis;
import redis.clients.jedis.JedisPubSub;
import redis.clients.jedis.StreamEntryID;
import redis.clients.jedis.args.ExpiryOption;
import redis.clients.jedis.args.GeoUnit;
import redis.clients.jedis.args.ListDirection;
import redis.clients.jedis.args.ListPosition;
import redis.clients.jedis.args.SortedSetOption;
import redis.clients.jedis.commands.ProtocolCommand;
import redis.clients.jedis.params.GetExParams;
import redis.clients.jedis.params.LPosParams;
import redis.clients.jedis.params.ScanParams;
import redis.clients.jedis.params.SetParams;
import redis.clients.jedis.params.SortingParams;
import redis.clients.jedis.params.XReadGroupParams;
import redis.clients.jedis.params.ZAddParams;
import redis.clients.jedis.params.ZParams;
import redis.clients.jedis.params.ZRangeParams;

class JedisClient extends Output {
    static Jedis connect(int port, String password, int database, String name) {
        var settings = DefaultJedisClientConfig.builder().password(password).database(database).clientName(name);
        return new Jedis(new HostAndPort("127.0.0.1", port), settings.build());
    }

    static Object subscribe() {
        var found = new TreeMap<String, String>();
        connect(6379, null, 0, null).subscribe(new JedisPubSub() {
            @Override
            public void onSubscribe(String channel, int count) {
                connect(6379, null, 0, null).publish(channel, "hi");
            }

            @Override
            public void onMessage(String channel, String text) {
                found.put(channel, text);
                unsubscribe();
            }
        }, "ch");
        return found;
    }

    static void callMethods(Jedis r) {
        out("GETDEL", () -> Arrays.asList(r.set("t4", "v"), r.getDel("t4"), r.getDel("t4")));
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
        out("SET KEEPTTL PERSIST", () -> Arrays.asList(r.setex("t2", 100, "v"), r.set("t2", "w", SetParams.setParams().keepTtl()), r.persist("t2")));
        out("GETEX", () -> Arrays.asList(r.set("t3", "v"), r.getEx("t3", GetExParams.getExParams().ex(100)), r.persist("t3")));
        out("INCRBY DECRBY", () -> Arrays.asList(r.incrBy("t6", 5), r.decrBy("t6", 2)));
        out("MSETNX", () -> Arrays.asList(r.msetnx("t7", "1", "t8", "2"), r.msetnx("t7", "1")));
        out("EXPIRE NX", () -> Arrays.asList(r.set("t13", "v"), r.expire("t13", 100, ExpiryOption.NX), r.expire("t13", 100, ExpiryOption.NX)));
        out("EXPIRETIME", () -> Arrays.asList(r.set("t14", "v"), r.expireAt("t14", 4000000000L), r.expireTime("t14")));
        out("COPY TYPE", () -> Arrays.asList(r.set("t17", "v"), r.copy("t17", "t18", false), r.type("t18"), r.type("none")));
        out("SORT", () -> Arrays.asList(r.rpush("t22", "3", "1", "2"), r.sort("t22", new SortingParams().limit(0, 2).desc())));
        out("HINCRBY HINCRBYFLOAT", () -> Arrays.asList(r.hincrBy("h3", "a", 5), r.hincrByFloat("h3", "b", 1.5)));
        out("HRANDFIELD", () -> Arrays.asList(r.hset("h5", "a", "1"), r.hrandfieldWithValues("h5", 1)));
        out("LINDEX LSET LINSERT", () -> Arrays.asList(r.rpush("l2", "a", "c"), r.linsert("l2", ListPosition.BEFORE, "c", "b"), r.lset("l2", 0, "x"), r.lindex("l2", 0)));
        out("LMOVE", () -> Arrays.asList(r.rpush("l4", "a"), r.lmove("l4", "l5", ListDirection.LEFT, ListDirection.RIGHT)));
        out("LPOS", () -> Arrays.asList(r.rpush("l6", "a", "b", "a"), r.lpos("l6", "a", LPosParams.lPosParams().rank(2))));
        out("LMPOP", () -> Arrays.asList(r.rpush("l7", "a", "b"), r.lmpop(ListDirection.LEFT, 2, "l7")));
        out("SSCAN", () -> Arrays.asList(new TreeSet<>(r.sscan("s3", "0").getResult())));
        out("ZADD GT CH", () -> Arrays.asList(r.zadd("z1", 3, "a", ZAddParams.zAddParams().gt().ch())));
        out("ZADD INCR", () -> Arrays.asList(r.zaddIncr("z1", 2.5, "a", ZAddParams.zAddParams())));
        out("ZRANGE BYSCORE", () -> Arrays.asList(r.zrange("z3", ZRangeParams.zrangeByScoreParams(1, 3).limit(0, 1))));
        out("ZRANGEBYSCORE ZCOUNT", () -> Arrays.asList(r.zrangeByScoreWithScores("z3", "-inf", "+inf"), r.zcount("z3", 1, 2)));
        out("ZUNION", () -> Arrays.asList(r.zunionWithScores(new ZParams(), "z3", "z2")));
        out("ZINTERSTORE", () -> Arrays.asList(r.zinterstore("z4", new ZParams().weights(2, 3), "z3", "z2"), r.zscore("z4", "a")));
        out("ZRANGESTORE", () -> Arrays.asList(r.zrangestore("z5", "z3", ZRangeParams.zrangeParams(0, -1))));
        out("ZSCAN", () -> Arrays.asList(r.zscan("z3", "0").getResult()));
        out("ZPOPMIN ZPOPMAX", () -> Arrays.asList(r.zpopmin("z3"), r.zpopmax("z3", 2)));
        out("ZMPOP", () -> Arrays.asList(r.zmpop(SortedSetOption.MIN, "z5")));
        out("ZREM ZREMRANGEBYSCORE", () -> Arrays.asList(r.zadd("z6", 1, "a"), r.zadd("z6", 2, "b"), r.zrem("z6", "a"), r.zremrangeByScore("z6", 0, 9)));
        out("DBSIZE TIME INFO", () -> Arrays.asList(r.dbSize() > 0, r.time().size(), r.info().contains("used_memory:")));
        out("EVAL", () -> Arrays.asList(r.set("e1", "v"), r.eval(SCRIPT, List.of("e1"), List.of())));
        out("EVALSHA", () -> Arrays.asList(r.evalsha(r.scriptLoad(SCRIPT), List.of("e1"), List.of())));
        out("XADD XRANGE", () -> Arrays.asList(r.xadd("x1", new StreamEntryID(1, 1), Map.of("a", "1")), r.xrange("x1", "-", "+")));
        out("XREADGROUP", () -> Arrays.asList(r.xgroupCreate("x1", "g", new StreamEntryID(0, 0), false), r.xreadGroup("g", "c", XReadGroupParams.xReadGroupParams().count(1), Map.of("x1", StreamEntryID.XREADGROUP_UNDELIVERED_ENTRY))));
        out("SETBIT BITCOUNT", () -> Arrays.asList(r.setbit("b3", 7, true), r.bitcount("b3")));
        out("GEOADD GEODIST", () -> Arrays.asList(r.geoadd("g1", 13, 38, "a"), r.geoadd("g1", 15, 37, "b"), r.geodist("g1", "a", "b", GeoUnit.KM)));
        out("SUBSCRIBE PUBLISH", () -> subscribe());
    }

    public static void main(String[] args) throws Exception {
        String password = args[0];
        Jedis r = connect(6379, null, 0, null);
        out("set ex nx", () -> Arrays.asList(r.set("m1", "v", SetParams.setParams().ex(100).nx()), r.set("m1", "w", SetParams.setParams().nx()), r.get("m1")));
        out("mset mget", () -> Arrays.asList(r.mset("m2", "1", "m3", "2"), r.mget("m2", "m3", "zz")));
        out("incrbyfloat", () -> r.incrByFloat("n1", 1.5));
        out("getrange", () -> r.getrange("m1", 0, 0));
        out("hset hgetall", () -> Arrays.asList(r.hset("m5", Map.of("a", "1", "b", "2")), new TreeMap<>(r.hgetAll("m5"))));
        out("rpush lrange", () -> Arrays.asList(r.rpush("m6", "a", "b"), r.lrange("m6", 0, -1)));
        out("lrem", () -> r.lrem("m6", 1, "a"));
        out("sadd smembers", () -> Arrays.asList(r.sadd("m7", "a", "b"), new TreeSet<>(r.smembers("m7"))));
        out("sinter", () -> new TreeSet<>(r.sinter("m7", "m7")));
        out("zadd zrange withscores", () -> Arrays.asList(r.zadd("m8", new TreeMap<>(Map.of("a", 1.0, "b", 2.0))), r.zrangeWithScores("m8", 0, -1)));
        out("zrange desc", () -> r.zrevrange("m8", 0, -1));
        out("scan iterate", () -> new TreeSet<>(r.scan("0", new ScanParams().match("m?").count(1000)).getResult()));
        out("hscan iterate", () -> {var o=new TreeSet<String>();for(var e:r.hscan("m5", "0").getResult())o.add(e.getKey()+e.getValue());return o;});
        out("pipeline", () -> {var k=r.pipelined();k.set("m9", "1");k.incr("m9");return k.syncAndReturnAll();});
        out("transaction", () -> {var k=r.multi();k.set("m9", "1");k.incr("m9");return k.exec();});
        out("watch conflict", () -> {r.watch("m9");connect(6379, null, 0, null).set("m9", "5");var k=r.multi();k.incr("m9");return k.exec();});
        out("expireat ttl", () -> Arrays.asList(r.expireAt("m1", 4000000000L), r.ttl("m1")>1000));
        out("rename", () -> r.rename("m2", "m2b"));
        out("connect db 1", () -> Arrays.asList(connect(6379, null, 1, null).set("d1", "x"), r.get("d1")));
        out("connect password", () -> connect(6380, password, 0, null).set("a", "b"));
        out("connect password db name", () -> connect(6380, password, 2, "n").set("a", "b"));
        out("connect no password", () -> connect(6380, null, 0, null).get("a"));
        callMethods(r);
        out("flushdb", () -> r.flushDB());

        sendAll((name, arguments) -> {
            ProtocolCommand command = name::getBytes;
            return r.sendCommand(command, arguments);
        });
    }
}
