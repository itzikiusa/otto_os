import java.io.ByteArrayOutputStream;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Map;

/** Otto for scripts in Java. */
public final class Pm {
    private Pm() {}

    /** What Otto answered instead of doing it. */
    public static final class Error extends RuntimeException {
        Error(String message) {
            super(message);
        }
    }

    public static final Variables environment = new Variables();
    public static final Variables variables = environment;
    public static final Variables globals = environment;
    public static final Request request = new Request();
    public static final Response response = new Response();
    public static final Jwt jwt = new Jwt();
    public static final Crypto crypto = new Crypto();

    private static OutputStream asks;
    private static InputStream answers;

    private static synchronized String call(String op, String... args) {
        List<String> texts = new ArrayList<>();
        texts.add(op);
        texts.addAll(Arrays.asList(args));
        StringBuilder question = new StringBuilder().append(texts.size()).append('\0');
        for (String text : texts) {
            if (text == null) {
                throw new Error("a text for Otto can't be null");
            }
            if (text.indexOf('\0') >= 0) {
                throw new Error("a text for Otto can't have a NUL character in it");
            }
            question.append(text).append('\0');
        }
        String tag;
        String text;
        try {
            if (asks == null) {
                asks = new FileOutputStream("/dev/fd/8");
                answers = new FileInputStream("/dev/fd/9");
            }
            asks.write(question.toString().getBytes(StandardCharsets.UTF_8));
            tag = read();
            text = read();
            if (tag.equals("f")) {
                return new String(Files.readAllBytes(Paths.get(text)), StandardCharsets.UTF_8);
            }
        } catch (IOException e) {
            throw new Error("Otto does not answer any more: " + e.getMessage());
        }
        if (tag.equals("e")) {
            throw new Error(text);
        }
        return tag.equals("s") ? text : null;
    }

    private static String read() throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        for (int b = answers.read(); b != 0; b = answers.read()) {
            if (b < 0) {
                throw new IOException("closed");
            }
            out.write(b);
        }
        return new String(out.toByteArray(), StandardCharsets.UTF_8);
    }

    /** The variables; a missing one is null. */
    public static final class Variables {
        public String get(String key) {
            return call("var.get", key);
        }

        public void set(String key, String value) {
            call("var.set", key, value);
        }

        public void unset(String key) {
            call("var.unset", key);
        }

        public boolean has(String key) {
            return call("var.has", key) != null;
        }
    }

    public static final class RequestHeaders {
        public String get(String name) {
            return call("request.header.get", name);
        }

        public void upsert(String name, String value) {
            call("request.header.upsert", name, value);
        }

        public void add(String name, String value) {
            call("request.header.add", name, value);
        }

        public void remove(String name) {
            call("request.header.remove", name);
        }
    }

    /** The request about to be sent. */
    public static final class Request {
        public final RequestHeaders headers = new RequestHeaders();

        public String method() {
            return call("request.method");
        }

        public void method(String value) {
            call("request.method", value);
        }

        public String url() {
            return call("request.url");
        }

        public void url(String value) {
            call("request.url", value);
        }

        public String body() {
            return call("request.body");
        }

        public void body(String value) {
            call("request.body", value);
        }
    }

    public static final class ResponseHeaders {
        public String get(String name) {
            return call("response.header", name);
        }

        public boolean has(String name) {
            return get(name) != null;
        }
    }

    /** The response to the request. */
    public static final class Response {
        public final ResponseHeaders headers = new ResponseHeaders();

        public int code() {
            return Integer.parseInt(call("response.code"));
        }

        public String status() {
            return call("response.status");
        }

        public long responseTime() {
            return Long.parseLong(call("response.time"));
        }

        public String text() {
            return call("response.text");
        }

        /**
         * The value at a path of the body, for example "data.items[0].id": a text as it is,
         * anything else as JSON, null when it is not there.
         */
        public String json(String path) {
            return call("response.json", path);
        }
    }

    public interface Check {
        void run() throws Exception;
    }

    /** Runs a check; it fails when the check throws (see check). */
    public static void test(String name, Check check) {
        try {
            check.run();
        } catch (Exception | AssertionError e) {
            call("test", name, e.getMessage() == null ? e.toString() : e.getMessage());
            return;
        }
        call("test", name);
    }

    /** Ends the script, or the test around it, unless ok. */
    public static void check(boolean ok, String message) {
        if (!ok) {
            throw new Error(message);
        }
    }

    /** Writes one line to the log. */
    public static void log(Object value) {
        System.out.println(value);
    }

    public static final class Jwt {
        /** The claims are a map or JSON text. */
        public String sign(Object claims, String key) {
            return sign(claims, key, Map.of());
        }

        public String sign(Object claims, String key, Map<String, ?> options) {
            List<String> args = new ArrayList<>();
            args.add(claims instanceof String ? (String) claims : toJson(claims));
            args.add(key == null ? "" : key);
            options.forEach((name, value) -> args.add(name + "=" + value));
            return call("jwt", args.toArray(new String[0]));
        }
    }

    public static final class Crypto {
        public String hmacSha256(String text, String key) {
            return hmacSha256(text, key, "hex");
        }

        /** Answers in "hex" or "base64". */
        public String hmacSha256(String text, String key, String encoding) {
            return call("hmac", text, key == null ? "" : key, encoding);
        }
    }

    private static String toJson(Object value) {
        if (value == null || value instanceof Number || value instanceof Boolean) {
            return String.valueOf(value);
        }
        StringBuilder out = new StringBuilder();
        if (value instanceof Map) {
            for (Map.Entry<?, ?> entry : ((Map<?, ?>) value).entrySet()) {
                out.append(out.length() == 0 ? "" : ",");
                out.append(toJson(String.valueOf(entry.getKey()))).append(':').append(toJson(entry.getValue()));
            }
            return "{" + out + "}";
        }
        if (value instanceof Iterable) {
            for (Object item : (Iterable<?>) value) {
                out.append(out.length() == 0 ? "" : ",").append(toJson(item));
            }
            return "[" + out + "]";
        }
        for (char c : value.toString().toCharArray()) {
            if (c == '"' || c == '\\') {
                out.append('\\').append(c);
            } else if (c < ' ') {
                out.append(String.format("\\u%04x", (int) c));
            } else {
                out.append(c);
            }
        }
        return "\"" + out + "\"";
    }
}
