import io.lettuce.core.KeyValue;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collection;
import java.util.Map;
import java.util.concurrent.Callable;

class Output {
    static final String SCRIPT = "return redis.call('GET', KEYS[1])";

    interface Send {
        Object send(String name, String[] arguments) throws Exception;
    }

    static String text(Object value) {
        if (value instanceof byte[] bytes) {
            return new String(bytes);
        }
        if (value instanceof KeyValue<?, ?> pair && !pair.hasValue()) {
            return pair.getKey() + "=nil";
        }
        var parts = new ArrayList<String>();
        if (value instanceof Map<?, ?> map) {
            map.forEach((key, item) -> parts.add(text(key) + "=" + text(item)));
            return parts.toString();
        }
        if (value instanceof Collection<?> items) {
            items.forEach(item -> parts.add(text(item)));
            return parts.toString();
        }
        return value instanceof Throwable error ? "ERR: " + error.getMessage() : String.valueOf(value);
    }

    static void out(String name, Callable<Object> call) {
        String text;
        try {
            text = text(call.call());
        } catch (Throwable error) {
            while (error.getCause() != null) {
                error = error.getCause();
            }
            text = text(error);
        }
        System.out.println(name + "\t" + text.replace("\n", "~").replace("\r", ""));
    }

    static void sendAll(Send send) throws Exception {
        for (String line : Files.readAllLines(Path.of("/clients/commands.txt"))) {
            String[] parts = line.split("\t");
            String[] words = parts[1].split(" ", 2);
            String[] arguments = words.length > 1 ? words[1].split(" ") : new String[0];
            out(parts[0], () -> send.send(words[0], arguments));
        }
    }
}
