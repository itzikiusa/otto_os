package test.laundry;

import static io.javalin.apibuilder.ApiBuilder.*;

import io.javalin.Javalin;
import io.javalin.http.HandlerType;
import io.javalin.http.staticfiles.Location;
import java.util.Map;
import test.laundry.loads.LoadController;
import test.laundry.loads.MachineController;

public final class Main {
  static final String API = "/api";

  public static void main(String[] args) {
    create().start("127.0.0.1", 7070);
  }

  public static Javalin create() {
    return Javalin.create(config -> {
      config.router.contextPath = "/laundry";
      config.startup.showJavalinBanner = false;
      config.staticFiles.add(files -> {
        files.hostedPath = "/assets";
        files.directory = "/public";
        files.location = Location.CLASSPATH;
      });
      config.routes.before("/admin/*", Login::needed);
      config.routes.apiBuilder(() -> {
        path(API, () -> {
          path("loads", () -> {
            get(LoadController::list);
            post(LoadController::create);
            path("{load-id}", () -> {
              get(LoadController::show);
              put(LoadController::replace);
              patch("weight", LoadController::weigh);
              delete(ctx -> ctx.status(204));
              post("photo", LoadController::photo);
            });
          });
          crud("machines/{machine-id}", new MachineController());
        });
        sse("/live", client -> client.close());
        ws("/socket", ws -> ws.onConnect(session -> {}));
      });
      config.routes
          .get("/", ctx -> ctx.result("laundry"))
          .head("/probe", ctx -> ctx.status(204))
          .options("/probe", ctx -> ctx.status(204))
          .get("/files/<path>", ctx -> ctx.result(ctx.pathParam("path")))
          .get("/raw/*", ctx -> ctx.result("raw"))
          .get("/old", ctx -> ctx.redirect("/laundry"))
          .addHttpHandler(HandlerType.TRACE, "/trace", ctx -> ctx.status(204))
          .post("/admin/reset", ctx -> ctx.status(202).json(Map.of("job", 7)))
          .post(System.getenv("APP_HOOK_PATH"), ctx -> ctx.status(204))
          .exception(IllegalStateException.class, (e, ctx) -> ctx.status(409))
          .error(404, ctx -> ctx.result("nothing"));
      for (String day : new String[] {"monday", "friday"}) {
        config.routes.get("/days/" + day, ctx -> ctx.result(day));
      }
    });
  }
}
