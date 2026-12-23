package test.reading;

import io.helidon.http.Method;
import io.helidon.webserver.WebServer;
import io.helidon.webserver.http.HttpRouting;
import io.helidon.webserver.http.HttpRules;
import io.helidon.webserver.http.HttpService;
import java.lang.reflect.Proxy;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;

/** Starts the application, writes the route table that the framework itself holds, and calls every route. */
public final class Truth {
  static {
    // A failure must end the program although the server threads still run.
    Thread.setDefaultUncaughtExceptionHandler((thread, e) -> {
      e.printStackTrace();
      Runtime.getRuntime().halt(1);
    });
  }

  static final List<String> rows = new ArrayList<>();

  static void row(Object method, String path, String... kind) {
    rows.add(method + "\t" + path + (kind.length > 0 ? "\t" + String.join("\t", kind) : ""));
  }

  static void write(String framework, String version, String how, int port, String... more) throws Exception {
    Files.write(Path.of("routes.tsv"), rows);
    var cmd = new ArrayList<>(List.of("python3", "routes_to_truth.py", "routes.tsv", "truth.json", framework, version, how, "--base", "http://127.0.0.1:" + port));
    cmd.addAll(List.of(more));
    int code = new ProcessBuilder(cmd).inheritIO().start().waitFor();
    System.exit(code);
  }

  /** Helidon cannot list its routes, so the builder it hands out notes every call before it passes it on. */
  static Object noted(Object real, String prefix) {
    Object[] self = new Object[1];
    return self[0] = Proxy.newProxyInstance(Truth.class.getClassLoader(), real.getClass().getInterfaces(), (proxy, method, args) -> {
      String name = method.getName();
      if (name.equals("register") && args.length == 2 && args[0] instanceof String at) {
        for (HttpService service : (HttpService[]) args[1]) {
          if (service.getClass().getName().contains("Static") || service.getClass().getName().contains("ClassPath")) row("GET", prefix + at + "/**", "static");
          HttpService inner = rules -> service.routing((HttpRules) noted(rules, prefix + at));
          method.invoke(real, at, new HttpService[] {inner});
        }
        return proxy;
      }
      String path = null, verb = name.toUpperCase();
      if (args != null) for (Object arg : args) {
        if (arg instanceof String s) path = s;
        else if (arg instanceof Method m) verb = m.text();
        else if (arg != null && arg.getClass().getName().contains("PathMatcher")) path = arg.toString().replace("exact: ", "");
      }
      if (path != null && !path.equals("any path")) row(verb, prefix + (path.equals("/") && !prefix.isEmpty() ? "" : path).replace("{+path}", "{path...}"));
      Object result = method.invoke(real, args);
      return result == real ? proxy : result;
    });
  }

  public static void main(String[] args) throws Exception {
    var routing = HttpRouting.builder();
    Main.routing((HttpRouting.Builder) noted(routing, ""));
    rows.forEach(r -> System.err.println("LISTED " + r));
    WebServer server = WebServer.builder().port(0).host("127.0.0.1").routing(routing).build().start();
    write("Helidon SE", "27.0.3", "the calls that the application makes on HttpRouting.Builder and HttpRules, noted by a proxy (Helidon has no listing); every route called", server.port());
  }
}
