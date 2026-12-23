package test.skydive;

import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.util.ArrayDeque;
import java.util.Deque;
import java.util.Map;
import java.util.Set;
import java.util.function.Function;
import org.springframework.boot.SpringApplication;
import org.springframework.boot.SpringBootVersion;
import org.springframework.core.io.Resource;
import org.springframework.http.HttpMethod;
import org.springframework.web.reactive.function.server.*;
import org.springframework.web.reactive.function.server.support.RouterFunctionMapping;
import org.springframework.web.reactive.result.method.annotation.RequestMappingHandlerMapping;
import reactor.core.publisher.Mono;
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
    var app = SpringApplication.run(SkydiveApplication.class, "--server.port=0", "--logging.level.root=error");
    int port = Integer.parseInt(app.getEnvironment().getProperty("local.server.port"));
    app.getBean("requestMappingHandlerMapping", RequestMappingHandlerMapping.class).getHandlerMethods().forEach((info, method) -> {
      boolean own = method.getBeanType().getName().startsWith("test.");
      var methods = info.getMethodsCondition().getMethods();
      for (var pattern : info.getPatternsCondition().getPatterns()) {
        String path = pattern.getPatternString();
        if (methods.isEmpty()) row("ANY", path, own ? "" : "implicit");
        for (var m : methods) row(m, path, own ? "" : "implicit");
      }
    });
    app.getBean("routerFunctionMapping", RouterFunctionMapping.class).getRouterFunction().accept(new Functions());
    row("GET", "/assets/**", "static");
    var doc = HttpClient.newHttpClient().send(HttpRequest.newBuilder(URI.create("http://127.0.0.1:" + port + "/v3/api-docs")).build(), HttpResponse.BodyHandlers.ofString()).body();
    Files.writeString(Path.of("openapi.json"), doc.replace("{*rest}", "{rest}").replace("{year:[0-9]{4}}", "{year}"));
    write("Spring WebFlux", "Spring Boot " + SpringBootVersion.getVersion(),
        "RequestMappingHandlerMapping and RouterFunctionMapping of the running application, plus its springdoc OpenAPI document; every route called", port, "--openapi", "openapi.json");
  }

  /** Walks functional routes with the framework's own visitors. */
  static final class Functions implements RouterFunctions.Visitor {
    private final Deque<String> prefix = new ArrayDeque<>();

    private static String[] read(RequestPredicate p) {
      String[] found = {"ANY", ""};
      p.accept(new RequestPredicates.Visitor() {
        public void method(Set<HttpMethod> methods) { found[0] = methods.iterator().next().name(); }
        public void path(String pattern) { found[1] += pattern; }
        @SuppressWarnings("removal") public void pathExtension(String extension) {}
        public void header(String name, String value) {}
        public void queryParam(String name, String value) {}
        public void version(String version) {}
        public void startAnd() {}
        public void and() {}
        public void endAnd() {}
        public void startOr() {}
        public void or() {}
        public void endOr() {}
        public void startNegate() {}
        public void endNegate() {}
        public void unknown(RequestPredicate predicate) {}
      });
      return found;
    }

    public void startNested(RequestPredicate p) { prefix.addLast(read(p)[1]); }
    public void endNested(RequestPredicate p) { prefix.removeLast(); }
    public void route(RequestPredicate p, HandlerFunction<?> handler) {
      String[] found = read(p);
      row(found[0], String.join("", prefix) + found[1]);
    }
    public void resources(Function<ServerRequest, Mono<Resource>> lookup) {}
    public void attributes(Map<String, Object> attributes) {}
    public void unknown(RouterFunction<?> function) {}
  }
}
