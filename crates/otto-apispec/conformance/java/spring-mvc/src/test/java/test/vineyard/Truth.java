package test.vineyard;

import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;

import org.springframework.boot.SpringApplication;
import org.springframework.boot.SpringBootVersion;
import org.springframework.http.HttpMethod;
import org.springframework.web.servlet.function.RequestPredicates;
import org.springframework.web.servlet.function.RouterFunction;
import org.springframework.web.servlet.function.RouterFunctions;
import org.springframework.web.servlet.function.ServerRequest;
import org.springframework.web.servlet.function.support.RouterFunctionMapping;
import org.springframework.web.servlet.mvc.method.annotation.RequestMappingHandlerMapping;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;

/** Starts the application, writes the route table that the framework itself holds, and calls every route. */
public final class Truth {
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
    var app = SpringApplication.run(VineyardApplication.class, "--server.port=0");
    int port = Integer.parseInt(app.getEnvironment().getProperty("local.server.port"));
    app.getBean("requestMappingHandlerMapping", RequestMappingHandlerMapping.class).getHandlerMethods().forEach((info, method) -> {
      boolean own = method.getBeanType().getName().startsWith("test.");
      var methods = info.getMethodsCondition().getMethods();
      for (String path : info.getPatternValues()) {
        if (methods.isEmpty()) row("ANY", path, own ? "" : "implicit");
        for (var m : methods) row(m, path, own ? "" : "implicit");
      }
    });
    app.getBean(RouterFunctionMapping.class).getRouterFunction().accept(new Functions());
    row("GET", "/labels/**", "static");
    row("GET", "/home");
    var doc = HttpClient.newHttpClient().send(HttpRequest.newBuilder(URI.create("http://127.0.0.1:" + port + "/v3/api-docs")).build(), HttpResponse.BodyHandlers.ofString()).body();
    // springdoc writes "/files/{*rest}" as it stands.
    Files.writeString(Path.of("openapi.json"), doc.replace("{*rest}", "{rest}").replace("{year:[0-9]{4}}", "{year}"));
    write("Spring MVC", "Spring Boot " + SpringBootVersion.getVersion(),
        "RequestMappingHandlerMapping and RouterFunctionMapping of the running application, plus its springdoc OpenAPI document; every route called", port, "--openapi", "openapi.json");
  }

  /** Walks functional routes with the framework's own visitors. */
  static final class Functions implements RouterFunctions.Visitor {
    private final java.util.ArrayDeque<String> prefix = new java.util.ArrayDeque<>();

    private static String[] read(org.springframework.web.servlet.function.RequestPredicate p) {
      String[] found = {"ANY", ""};
      p.accept(new RequestPredicates.Visitor() {
        public void method(java.util.Set<HttpMethod> methods) { found[0] = methods.iterator().next().name(); }
        public void path(String pattern) { found[1] += pattern; }
        @SuppressWarnings("removal") public void pathExtension(String extension) {}
        public void header(String name, String value) {}
        public void param(String name, String value) {}
        public void version(String version) {}
        public void startAnd() {}
        public void and() {}
        public void endAnd() {}
        public void startOr() {}
        public void or() {}
        public void endOr() {}
        public void startNegate() {}
        public void endNegate() {}
        public void unknown(org.springframework.web.servlet.function.RequestPredicate predicate) {}
      });
      return found;
    }

    public void startNested(org.springframework.web.servlet.function.RequestPredicate p) { prefix.addLast(read(p)[1]); }
    public void endNested(org.springframework.web.servlet.function.RequestPredicate p) { prefix.removeLast(); }
    public void route(org.springframework.web.servlet.function.RequestPredicate p, org.springframework.web.servlet.function.HandlerFunction<?> h) {
      var r = read(p);
      row(r[0], String.join("", prefix) + r[1]);
    }
    public void resources(java.util.function.Function<ServerRequest, java.util.Optional<org.springframework.core.io.Resource>> f) {}
    public void attributes(java.util.Map<String, Object> attributes) {}
    public void unknown(RouterFunction<?> f) {}
  }
}
