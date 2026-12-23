package test.reef;

import java.net.URI;
import org.glassfish.grizzly.http.server.HttpServer;
import org.glassfish.jersey.grizzly2.httpserver.GrizzlyHttpServerFactory;
import org.glassfish.jersey.server.model.Resource;
import org.glassfish.jersey.server.model.ResourceMethod;
import org.glassfish.jersey.server.monitoring.ApplicationEvent;
import org.glassfish.jersey.server.monitoring.ApplicationEventListener;
import org.glassfish.jersey.server.monitoring.RequestEvent;
import org.glassfish.jersey.server.monitoring.RequestEventListener;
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

  static String join(String a, String b) {
    return a.replaceAll("/$", "") + "/" + b.replaceAll("^/", "");
  }

  static void walk(Resource resource, String prefix) {
    String path = resource.getPath() == null ? prefix : join(prefix, resource.getPath());
    for (ResourceMethod m : resource.getResourceMethods()) {
      boolean own = !m.isExtended();
      row(m.getHttpMethod(), path, own ? "" : "implicit");
    }
    ResourceMethod locator = resource.getResourceLocator();
    if (locator != null) {
      Resource below = Resource.from(locator.getInvocable().getRawResponseType());
      if (below == null) below = Resource.builder(locator.getInvocable().getRawResponseType()).build();
      walk(below, path);
    }
    for (Resource child : resource.getChildResources()) walk(child, path);
  }

  public static void main(String[] args) throws Exception {
    var app = new ReefApplication();
    app.register(new ApplicationEventListener() {
      @Override public void onEvent(ApplicationEvent event) {
        if (event.getType() == ApplicationEvent.Type.INITIALIZATION_FINISHED) {
          for (Resource r : event.getResourceModel().getResources()) {
            if (r.getPath() != null && !r.getPath().startsWith("application.wadl")) walk(r, "/reef");
          }
        }
      }
      @Override public RequestEventListener onRequest(RequestEvent event) { return null; }
    });
    HttpServer server = GrizzlyHttpServerFactory.createHttpServer(URI.create("http://127.0.0.1:0/"), app);
    int port = server.getListeners().iterator().next().getPort();
    write("Jersey (JAX-RS)", org.glassfish.jersey.internal.Version.getVersion(), "the resource model of the running application (ApplicationEvent.getResourceModel()); every route called", port);
  }
}
