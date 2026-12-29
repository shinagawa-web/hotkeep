import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Set;
import redis.clients.jedis.CommandObjects;
import redis.clients.jedis.DefaultJedisClientConfig;
import redis.clients.jedis.HostAndPort;
import redis.clients.jedis.RedisClient;
import redis.clients.jedis.RedisClusterClient;
import redis.clients.jedis.RedisProtocol;
import redis.clients.jedis.Response;
import redis.clients.jedis.Transaction;

class JedisClusterChecks extends ClusterChecks {
    static final HostAndPort FIRST = new HostAndPort("127.0.0.1", 7001);

    final RedisClusterClient cluster = RedisClusterClient.create(FIRST);
    final RedisClusterClient reader = RedisClusterClient.builder()
        .nodes(Set.of(FIRST))
        .clientConfig(DefaultJedisClientConfig.builder().readOnlyForRedisClusterReplicas().build())
        .build();
    final CommandObjects commands = new CommandObjects(RedisProtocol.RESP2);

    @Override
    void set(String key, String value) {
        expect(cluster.set(key, value), "OK");
    }

    @Override
    String get(String key) {
        return cluster.get(key);
    }

    @Override
    String getFromReplica(String key) {
        return reader.executeCommandToReplica(commands.get(key));
    }

    @Override
    long increase(String key) {
        return cluster.incr(key);
    }

    @Override
    List<String> setAndGetAll(List<String> keys, List<String> values) {
        var pairs = new ArrayList<String>();
        for (int place = 0; place < keys.size(); place++) {
            pairs.addAll(List.of(keys.get(place), values.get(place)));
        }
        expect(cluster.mset(pairs.toArray(String[]::new)), "OK");
        return cluster.mget(keys.toArray(String[]::new));
    }

    @Override
    List<Object> increaseInPipeline(String key, int count) {
        try (var pipeline = cluster.pipelined()) {
            var replies = new ArrayList<Response<Long>>();
            for (int number = 0; number < count; number++) {
                replies.add(pipeline.incr(key));
            }
            pipeline.sync();
            return new ArrayList<>(replies.stream().map(Response::get).toList());
        }
    }

    /** Jedis has no transactions for a whole cluster, only on the connection of a slot. */
    @Override
    List<Object> setAndIncrease(String key) {
        try (var connection = cluster.getConnectionFromSlot(slotOf(key)); var transaction = new Transaction(connection)) {
            transaction.set(key, "1");
            transaction.incr(key);
            return transaction.exec();
        }
    }

    @Override
    void startServerAgain() throws Exception {
        try (var client = RedisClient.create("127.0.0.1", 6379)) {
            client.set("before", "1");
            shutDown(6379);
            until(() -> client.set("after", "2"));
            expect(client.mget("before", "after"), Arrays.asList(null, "2"));
        }
    }

    public static void main(String[] arguments) {
        new JedisClusterChecks().run();
    }
}
