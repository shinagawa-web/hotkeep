import java.util.Arrays;
import java.util.Map;
import java.util.TreeMap;
import java.util.TreeSet;
import redis.clients.jedis.DefaultJedisClientConfig;
import redis.clients.jedis.HostAndPort;
import redis.clients.jedis.Jedis;
import redis.clients.jedis.commands.ProtocolCommand;
import redis.clients.jedis.params.ScanParams;
import redis.clients.jedis.params.SetParams;

class JedisClient extends Output {
    static Jedis connect(int port, String password, int database, String name) {
        var settings = DefaultJedisClientConfig.builder().password(password).database(database).clientName(name);
        return new Jedis(new HostAndPort("127.0.0.1", port), settings.build());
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
        out("flushdb", () -> r.flushDB());

        sendAll((name, arguments) -> {
            ProtocolCommand command = name::getBytes;
            return r.sendCommand(command, arguments);
        });
    }
}
