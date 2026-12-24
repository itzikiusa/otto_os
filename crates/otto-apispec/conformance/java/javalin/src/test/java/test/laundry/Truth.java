package test.laundry;

import io.javalin.http.HandlerType;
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
    var app = Main.create();
    app.start("127.0.0.1", 0);
    for (var endpoint : app.unsafe.internalRouter.allHttpHandlers()) {
      var e = endpoint.endpoint;
      if (!e.method.isHttpMethod()) continue; // before, after
      row(e.method.name(), "/laundry" + (e.path.startsWith("/") ? e.path : "/" + e.path).replaceAll("<(\\w+)>", "{$1...}")
          .replaceAll("^(/.+)/$", "$1")); // crud() lists "machines/"; Javalin ignores the slash
    }
    row("GET", "/laundry/assets/**", "static");
    row("GET", "/laundry/socket", "websocket");
    write("Javalin", "7.3.0", "the endpoints in the router of the running application (unsafe.internalRouter.allHttpHandlers()); every route called", app.port());
  }
}
