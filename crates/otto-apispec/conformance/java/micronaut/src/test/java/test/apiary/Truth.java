package test.apiary;

import io.micronaut.runtime.Micronaut;
import io.micronaut.runtime.server.EmbeddedServer;
import io.micronaut.web.router.Router;
import io.micronaut.web.router.UriRouteInfo;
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

  /** RFC 6570 to the plain form of routes_to_truth.py. */
  static String braces(String template) {
    var query = java.util.regex.Pattern.compile("\\{\\?([^}]*)}").matcher(template);
    String tail = "";
    while (query.find()) {
      for (String name : query.group(1).replace("*", "").split(",")) tail += (tail.isEmpty() ? "?" : "&") + name + "={" + name + "}";
      template = template.replace(query.group(), "");
    }
    return template.replaceAll("\\{/(\\w+)}", "/{$1?}").replaceAll("\\{\\+(\\w+)}", "{$1...}").replaceAll("\\{(\\w+):[^}]*}", "{$1}") + tail;
  }

  public static void main(String[] args) throws Exception {
    var context = Micronaut.build(args).mainClass(Application.class).properties(java.util.Map.of("micronaut.server.port", -1, "micronaut.server.host", "127.0.0.1")).start();
    var gets = new java.util.HashSet<String>();
    context.getBean(Router.class).uriRoutes().forEach(r -> {
      if (r.getHttpMethodName().equals("GET")) gets.add(((UriRouteInfo<?, ?>) r).getUriMatchTemplate().toString());
    });
    context.getBean(Router.class).uriRoutes().forEach(r -> {
      var info = (UriRouteInfo<?, ?>) r;
      boolean own = info.getDeclaringType().getName().startsWith("test.");
      // Every GET brings its HEAD.
      own &= !(info.getHttpMethodName().equals("HEAD") && gets.contains(info.getUriMatchTemplate().toString()));
      row(info.getHttpMethodName(), braces(info.getUriMatchTemplate().toString()), own ? "" : "implicit");
    });
    row("GET", "/apiary/labels/**", "static");
    int port = context.getBean(EmbeddedServer.class).getPort();
    write("Micronaut", io.micronaut.core.version.VersionUtils.getMicronautVersion(), "Router.uriRoutes() of the running application; every route called", port);
  }
}
