import io.lettuce.core.LettuceFutures;
import io.lettuce.core.ReadFrom;
import io.lettuce.core.RedisClient;
import io.lettuce.core.RedisFuture;
import io.lettuce.core.RedisURI;
import io.lettuce.core.cluster.ClusterClientOptions;
import io.lettuce.core.cluster.ClusterTopologyRefreshOptions;
import io.lettuce.core.cluster.RedisClusterClient;
import io.lettuce.core.cluster.api.StatefulRedisClusterConnection;
import io.lettuce.core.pubsub.RedisPubSubAdapter;
import java.time.Duration;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.TimeUnit;

class LettuceClusterChecks extends ClusterChecks {
    final StatefulRedisClusterConnection<String, String> cluster = connect();
    final StatefulRedisClusterConnection<String, String> reader = connect();

    static StatefulRedisClusterConnection<String, String> connect() {
        var client = RedisClusterClient.create(address(7001));
        var refresh = ClusterTopologyRefreshOptions.builder()
            .enableAllAdaptiveRefreshTriggers()
            .adaptiveRefreshTriggersTimeout(Duration.ofMillis(500))
            .enablePeriodicRefresh(Duration.ofSeconds(1));
        client.setOptions(ClusterClientOptions.builder().topologyRefreshOptions(refresh.build()).build());
        return client.connect();
    }

    static RedisURI address(int port) {
        return RedisURI.builder().withHost("127.0.0.1").withPort(port).withTimeout(Duration.ofSeconds(2)).build();
    }

    @Override
    void set(String key, String value) {
        expect(cluster.sync().set(key, value), "OK");
    }

    @Override
    String get(String key) {
        return cluster.sync().get(key);
    }

    @Override
    String getFromReplica(String key) {
        reader.setReadFrom(ReadFrom.REPLICA);
        return reader.sync().get(key);
    }

    @Override
    long increase(String key) {
        return cluster.sync().incr(key);
    }

    @Override
    List<String> setAndGetAll(List<String> keys, List<String> values) {
        var pairs = new LinkedHashMap<String, String>();
        for (int place = 0; place < keys.size(); place++) {
            pairs.put(keys.get(place), values.get(place));
        }
        expect(cluster.sync().mset(pairs), "OK");
        var found = cluster.sync().mget(keys.toArray(String[]::new));
        return found.stream().map(pair -> pair.getValueOrElse(null)).toList();
    }

    @Override
    List<Object> increaseInPipeline(String key, int count) throws Exception {
        var replies = new ArrayList<RedisFuture<Long>>();
        for (int number = 0; number < count; number++) {
            replies.add(cluster.async().incr(key));
        }
        LettuceFutures.awaitAll(5, TimeUnit.SECONDS, replies.toArray(RedisFuture[]::new));
        var numbers = new ArrayList<Object>();
        for (var reply : replies) {
            numbers.add(reply.get());
        }
        return numbers;
    }

    /** Lettuce has no transactions for a whole cluster, only on the connection of a server. */
    @Override
    List<Object> setAndIncrease(String key) {
        var server = cluster.getConnection("127.0.0.1", findServers(slotOf(key)).owner().port()).sync();
        server.multi();
        server.set(key, "1");
        server.incr(key);
        return server.exec().stream().toList();
    }

    @Override
    void startServerAgain() throws Exception {
        var client = RedisClient.create(address(6379));
        var commands = client.connect().sync();
        var subscriber = client.connectPubSub();
        var messages = new CopyOnWriteArrayList<String>();
        subscriber.addListener(new RedisPubSubAdapter<String, String>() {
            @Override
            public void message(String channel, String text) {
                messages.add(text);
            }
        });
        subscriber.sync().subscribe("news");
        commands.set("before", "1");
        shutDown(6379);
        until(() -> commands.set("after", "2"));
        expect(commands.get("before"), null);
        expect(commands.get("after"), "2");
        until(() -> {
            commands.publish("news", "hello");
            expect(messages.isEmpty(), false);
        });
    }

    public static void main(String[] arguments) {
        new LettuceClusterChecks().run();
    }
}
