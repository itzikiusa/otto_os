package test.tram;

import io.vertx.ext.web.Router;
import io.vertx.ext.web.impl.RouteImpl;
import jakarta.enterprise.event.Observes;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;

/** Copied into the throwaway build only: writes the routes of the Vert.x router that Quarkus runs on. */
public class TruthListing {
  void start(@Observes io.quarkus.runtime.StartupEvent event, Router router) throws Exception {
    var rows = new ArrayList<String>();
    for (var route : router.getRoutes()) {
      rows.add(route.methods() + "\t" + route.getPath() + "\t" + route.isRegexPath());
    }
    Files.write(Path.of("router.txt"), rows);
  }
}
