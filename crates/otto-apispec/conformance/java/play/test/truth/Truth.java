package truth;

import play.Application;
import play.inject.guice.GuiceApplicationBuilder;
import play.routing.Router;
import play.test.TestServer;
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

  public static void main(String[] args) throws Exception {
    Application app = new GuiceApplicationBuilder().build();
    for (var route : app.injector().instanceOf(Router.class).documentation()) {
      // The pattern of a parameter stands behind its name: $id<[^/]+>
      String path = route.getPathPattern().replaceAll("\\$(\\w+)<\\.\\+>", "{$1...}").replaceAll("\\$(\\w+)<[^>]*>", "{$1}");
      System.err.println("LISTED " + route.getHttpMethod() + " " + route.getPathPattern());
      row(route.getHttpMethod(), path, route.getControllerMethodInvocation().contains("Assets") ? "static" : "");
    }
    TestServer server = new TestServer(0, app);
    server.start();
    write("Play", play.core.PlayVersion.current(), "Router.documentation() of the running application; every route called", server.getRunningHttpPort().getAsInt());
  }
}
