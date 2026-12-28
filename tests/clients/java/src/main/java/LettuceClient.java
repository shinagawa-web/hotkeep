import io.lettuce.core.RedisClient;
import io.lettuce.core.RedisURI;
import io.lettuce.core.ScanArgs;
import io.lettuce.core.ScanIterator;
import io.lettuce.core.SetArgs;
import io.lettuce.core.api.sync.RedisCommands;
import io.lettuce.core.codec.StringCodec;
import io.lettuce.core.output.NestedMultiOutput;
import io.lettuce.core.protocol.CommandArgs;
import io.lettuce.core.protocol.ProtocolKeyword;
import java.time.Duration;
import java.util.Arrays;
import java.util.Map;
import java.util.TreeMap;
import java.util.TreeSet;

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
