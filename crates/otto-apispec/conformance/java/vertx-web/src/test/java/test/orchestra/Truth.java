package test.orchestra;

import io.vertx.core.Vertx;
import io.vertx.ext.web.Route;
import io.vertx.ext.web.Router;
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

  static void walk(Router router, String prefix) throws Exception {
    for (Route route : router.getRoutes()) {
      String path = route.getPath();
      if (path == null && !route.isRegexPath()) continue; // a handler for every path
      if (path == null) {
        // Only toString() shows the pattern of a regular expression.
        var pattern = java.util.regex.Pattern.compile("pattern=([^,]+), ").matcher(route.toString());
        if (!pattern.find()) throw new IllegalStateException(route.toString());
        for (var method : route.methods()) row(method.name(), pattern.group(1), "regex");
        continue;
      }
      if (route.getSubRouter() != null) {
        walk(route.getSubRouter(), prefix + path.replaceAll("/(\\*)?$", ""));
        continue;
      }
      String kind = path != null && path.startsWith("/assets/") ? "static" : "";
      String full = prefix + path; // "/" below a mount answers only with the slash
      if (path.endsWith("/") && path.length() > 1) full += "*";
      if (route.methods() == null) row(kind.isEmpty() ? "ANY" : "GET", full, kind);
      else for (var method : route.methods()) row(method.name(), full, kind);
    }
  }

  public static void main(String[] args) throws Exception {
    Vertx vertx = Vertx.vertx();
    var verticle = new MainVerticle();
    verticle.init(vertx, null);
    Router router = verticle.routes();
    walk(router, "");
    rows.forEach(r -> System.err.println("LISTED " + r));
    var server = vertx.createHttpServer().requestHandler(router).listen(0, "127.0.0.1").toCompletionStage().toCompletableFuture().get();
    write("Vert.x Web", "5.2.5", "Router.getRoutes() of the running router and its sub routers; every route called", server.actualPort(), "--style", "colon");
  }
}
