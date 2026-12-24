package test.ferryline;

import io.dropwizard.core.Configuration;
import io.dropwizard.core.setup.Environment;
import org.eclipse.jetty.server.ServerConnector;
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

  static void walk(Resource resource, String prefix) {
    String path = resource.getPath() == null ? prefix : prefix.replaceAll("/$", "") + "/" + resource.getPath().replaceAll("^/", "");
    for (ResourceMethod m : resource.getResourceMethods()) row(m.getHttpMethod(), path, m.isExtended() ? "implicit" : "");
    for (Resource child : resource.getChildResources()) walk(child, path);
  }

  public static void main(String[] args) throws Exception {
    new FerryApplication() {
      @Override
      public void run(Configuration configuration, Environment environment) {
        super.run(configuration, environment);
        environment.jersey().register(new ApplicationEventListener() {
          @Override public void onEvent(ApplicationEvent event) {
            if (event.getType() == ApplicationEvent.Type.INITIALIZATION_FINISHED)
              event.getResourceModel().getResources().stream().filter(r -> r.getPath() != null).forEach(r -> walk(r, "/line/api"));
          }
          @Override public RequestEventListener onRequest(RequestEvent event) { return null; }
        });
        environment.lifecycle().addServerLifecycleListener(server -> new Thread(() -> {
          try {
            row("GET", "/line/static/**", "static");
            int port = ((ServerConnector) server.getConnectors()[0]).getLocalPort();
            write("Dropwizard", "5.0.2", "the Jersey resource model of the running application; every route called", port);
          } catch (Exception e) {
            e.printStackTrace();
            Runtime.getRuntime().halt(1);
          }
        }).start());
      }
    }.run(args);
  }
}
