package test.orchestra.players;

import io.vertx.core.Vertx;
import io.vertx.core.json.JsonArray;
import io.vertx.core.json.JsonObject;
import io.vertx.ext.web.Router;
import io.vertx.ext.web.RoutingContext;
import java.util.List;

public class PlayerRoutes {
  public Router router(Vertx vertx) {
    Router router = Router.router(vertx);
    router.get("/").handler(this::list);
    router.post("/").consumes("application/json").handler(this::add);
    router.get("/:playerId").handler(this::show);
    router.put("/:playerId").handler(this::replace);
    router.patch("/:playerId/chair").handler(this::chair);
    router.post("/:playerId/photo").handler(this::photo);
    return router;
  }

  private void list(RoutingContext ctx) {
    String section = ctx.request().getParam("section");
    List<String> limit = ctx.queryParam("limit");
    ctx.response().putHeader("X-Seen", ctx.request().getHeader("X-Trace-Id") + (ctx.request().getCookie("theme") == null ? "" : "dark"));
    ctx.json(new JsonArray().add(JsonObject.mapFrom(new Player(limit.isEmpty() ? 1 : Integer.parseInt(limit.get(0)), section, 3, List.of("oboe")))));
  }

  private void add(RoutingContext ctx) {
    Player player = ctx.body().asPojo(Player.class);
    ctx.response().setStatusCode(201).putHeader("content-type", "application/json").end(JsonObject.mapFrom(player).encode());
  }

  private void show(RoutingContext ctx) {
    int id = Integer.parseInt(ctx.pathParam("playerId"));
    if (id == 0) {
      ctx.response().setStatusCode(404).end("no such player");
      return;
    }
    ctx.json(new Player(id, "Ann", 1, List.of("oboe")));
  }

  private void replace(RoutingContext ctx) {
    JsonObject body = ctx.body().asJsonObject();
    ctx.json(new JsonObject().put("name", body.getString("name")).put("chair_no", body.getInteger("chair_no", 1)));
  }

  private void chair(RoutingContext ctx) {
    ctx.json(new JsonObject().put("chair", ctx.request().getFormAttribute("chair")));
  }

  private void photo(RoutingContext ctx) {
    var upload = ctx.fileUploads().stream().filter(f -> f.name().equals("photo")).findFirst();
    ctx.response().setStatusCode(upload.isPresent() ? 201 : 400).end(upload.map(f -> f.fileName()).orElse("photo missing"));
  }
}
