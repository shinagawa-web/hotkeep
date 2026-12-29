import java.net.Socket;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Objects;
import java.util.concurrent.Callable;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import redis.clients.jedis.Jedis;

/** Uses a cluster while slots move and servers change or stop, and a server that starts again. */
abstract class ClusterChecks {
    record Server(String id, int port, String primary, List<int[]> ranges) {
        boolean has(int slot) {
            return ranges.stream().anyMatch(range -> range[0] <= slot && slot <= range[1]);
        }
    }

    /** The primary of a slot, one of its replicas and another primary. */
    record Servers(Server owner, Server replica, Server other) {}

    interface Action {
        void run() throws Exception;
    }

    abstract void set(String key, String value) throws Exception;

    abstract String get(String key) throws Exception;

    abstract String getFromReplica(String key) throws Exception;

    abstract long increase(String key) throws Exception;

    /** Sets all keys and reads them again, each with one command for many slots. */
    abstract List<String> setAndGetAll(List<String> keys, List<String> values) throws Exception;

    abstract List<Object> increaseInPipeline(String key, int count) throws Exception;

    /** The replies of SET key 1 and INCR key in one transaction. */
    abstract List<Object> setAndIncrease(String key) throws Exception;

    abstract void startServerAgain() throws Exception;

    static void check(String name, Action action) {
        String result = "ok";
        try {
            action.run();
        } catch (Throwable error) {
            result = String.valueOf(error).replace("\n", "~").replace("\r", "");
        }
        System.out.println(name + "\t" + result);
    }

    static void expect(Object actual, Object expected) {
        if (!Objects.equals(actual, expected)) {
            throw new IllegalStateException(actual + " instead of " + expected);
        }
    }

    static <T> T until(Callable<T> call) throws Exception {
        long end = System.nanoTime() + 30_000_000_000L;
        while (true) {
            try {
                return call.call();
            } catch (Exception error) {
                if (System.nanoTime() > end) {
                    throw error;
                }
                Thread.sleep(100);
            }
        }
    }

    static void until(Action action) throws Exception {
        until(() -> {
            action.run();
            return null;
        });
    }

    static Object ask(int port, String... words) {
        try (var client = new Jedis("127.0.0.1", port, 10_000)) {
            var arguments = Arrays.copyOfRange(words, 1, words.length);
            return readable(client.sendCommand(() -> words[0].getBytes(), arguments));
        }
    }

    static Object readable(Object reply) {
        return switch (reply) {
            case byte[] bytes -> new String(bytes);
            case List<?> items -> items.stream().map(ClusterChecks::readable).toList();
            case null, default -> reply;
        };
    }

    static void shutDown(int port) throws Exception {
        try (var socket = new Socket("127.0.0.1", port)) {
            socket.setSoTimeout(10_000);
            socket.getOutputStream().write("SHUTDOWN NOSAVE\r\n".getBytes());
            socket.getInputStream().readAllBytes();
        }
    }

    static int slotOf(String key) {
        return ((Long) ask(7001, "CLUSTER", "KEYSLOT", key)).intValue();
    }

    static Servers findServers(int slot, int... asked) {
        String text = null;
        for (int port : asked.length > 0 ? asked : new int[] {7001, 7002, 7003, 7004, 7005, 7006}) {
            try {
                text = (String) ask(port, "CLUSTER", "NODES");
                break;
            } catch (RuntimeException error) {
                continue;
            }
        }
        var servers = new ArrayList<Server>();
        for (String line : text.split("\n")) {
            String[] words = line.split(" ");
            if (words[2].contains("fail")) {
                continue;
            }
            var ranges = new ArrayList<int[]>();
            for (int place = 8; place < words.length && !words[place].startsWith("["); place++) {
                String[] ends = words[place].split("-");
                ranges.add(new int[] {Integer.parseInt(ends[0]), Integer.parseInt(ends[ends.length - 1])});
            }
            int port = Integer.parseInt(words[1].split("@")[0].split(":")[1]);
            servers.add(new Server(words[0], port, words[3], ranges));
        }
        var owner = servers.stream().filter(server -> server.has(slot)).findFirst().orElse(null);
        var replica = servers.stream().filter(server -> owner != null && server.primary.equals(owner.id)).findFirst();
        var other = servers.stream().filter(server -> server != owner && !server.ranges.isEmpty()).findFirst();
        return new Servers(owner, replica.orElse(null), other.orElse(null));
    }

    void underLoad(String key, Action disturb) throws Exception {
        var acknowledged = new AtomicInteger();
        var stopped = new AtomicBoolean();
        var worker = new Thread(() -> {
            while (!stopped.get()) {
                try {
                    increase(key);
                    acknowledged.incrementAndGet();
                } catch (Exception error) {
                    Thread.yield();
                }
            }
        });
        worker.start();
        try {
            until(() -> expectMore(acknowledged, 100));
            disturb.run();
            int before = acknowledged.get();
            until(() -> expectMore(acknowledged, before + 100));
        } finally {
            stopped.set(true);
            worker.join();
        }
        long value = Long.parseLong(until(() -> get(key)));
        if (value < acknowledged.get()) {
            throw new IllegalStateException(acknowledged + " writes were acknowledged, " + value + " are left");
        }
    }

    static void expectMore(AtomicInteger acknowledged, int than) {
        if (acknowledged.get() <= than) {
            throw new IllegalStateException("no write succeeds, " + acknowledged + " did before");
        }
    }

    void moveSlot() throws Exception {
        for (int number = 0; number < 200; number++) {
            set("{m}:" + number, String.valueOf(number));
        }
        int slot = slotOf("{m}");
        String name = String.valueOf(slot);
        var servers = findServers(slot);
        int source = servers.owner.port;
        int target = servers.other.port;
        underLoad("{m}:count", () -> {
            ask(target, "CLUSTER", "SETSLOT", name, "IMPORTING", servers.owner.id);
            ask(source, "CLUSTER", "SETSLOT", name, "MIGRATING", servers.other.id);
            while (true) {
                var keys = (List<?>) ask(source, "CLUSTER", "GETKEYSINSLOT", name, "10");
                if (keys.isEmpty()) {
                    break;
                }
                var words = new ArrayList<>(List.of("MIGRATE", "127.0.0.1", String.valueOf(target), "", "0", "5000", "KEYS"));
                keys.forEach(key -> words.add((String) key));
                ask(source, words.toArray(String[]::new));
            }
            ask(target, "CLUSTER", "SETSLOT", name, "NODE", servers.other.id);
            ask(source, "CLUSTER", "SETSLOT", name, "NODE", servers.other.id);
        });
        expect(findServers(slot, target).owner.port, target);
        expectNumbers("{m}:", 200);
    }

    void expectNumbers(String start, int count) throws Exception {
        for (int number = 0; number < count; number++) {
            String key = start + number;
            expect(until(() -> get(key)), String.valueOf(number));
        }
    }

    void failOver() throws Exception {
        int slot = slotOf("{f}");
        int replica = findServers(slot).replica.port;
        underLoad("{f}:count", () -> {
            expect(ask(replica, "CLUSTER", "FAILOVER"), "OK");
            until(() -> expect(findServers(slot, replica).owner.port, replica));
        });
    }

    void losePrimary() throws Exception {
        var servers = findServers(slotOf("{k}"));
        for (int number = 0; number < 50; number++) {
            set("{k}:" + number, String.valueOf(number));
        }
        until(() -> expect(ask(servers.replica.port, "DBSIZE"), ask(servers.owner.port, "DBSIZE")));
        shutDown(servers.owner.port);
        until(() -> set("{k}:after", "1"));
        expectNumbers("{k}:", 50);
    }

    void useManyThreads() throws Exception {
        var failures = new AtomicInteger();
        var threads = new ArrayList<Thread>();
        for (int number = 0; number < 50; number++) {
            threads.add(new Thread(() -> {
                for (int count = 0; count < 200; count++) {
                    try {
                        increase("threads:" + count);
                    } catch (Exception error) {
                        failures.incrementAndGet();
                    }
                }
            }));
        }
        threads.forEach(Thread::start);
        for (Thread thread : threads) {
            thread.join();
        }
        expect(failures.get(), 0);
        for (int count = 0; count < 200; count++) {
            expect(get("threads:" + count), "50");
        }
    }

    void run() {
        check("keys on all servers", () -> {
            for (int number = 0; number < 300; number++) {
                set("key:" + number, String.valueOf(number));
            }
            expectNumbers("key:", 300);
        });
        check("many slots in one command", () -> {
            var keys = new ArrayList<String>();
            var values = new ArrayList<String>();
            for (int number = 0; number < 100; number++) {
                keys.add("many:" + number);
                values.add(String.valueOf(number));
            }
            expect(setAndGetAll(keys, values), values);
        });
        check("pipeline", () -> {
            var replies = increaseInPipeline("{p}:count", 100);
            expect(replies.size(), 100);
            expect(replies.get(99), 100L);
        });
        check("transaction", () -> expect(setAndIncrease("{t}:a"), List.of("OK", 2L)));
        check("reads from replicas", () -> {
            Objects.requireNonNull(findServers(0).replica, "there is no replica");
            for (int number = 0; number < 300; number++) {
                String key = "key:" + number;
                String value = String.valueOf(number);
                until(() -> expect(getFromReplica(key), value));
            }
        });
        check("50 threads", this::useManyThreads);
        check("writes while a slot moves", this::moveSlot);
        check("writes during a failover", this::failOver);
        check("a primary is lost", this::losePrimary);
        check("the server starts again", this::startServerAgain);
        check("done", () -> {});
        System.exit(0);
    }
}
