package test.orchestra;

import io.vertx.core.AbstractVerticle;
import io.vertx.core.Promise;
import io.vertx.core.http.HttpMethod;
import io.vertx.core.json.JsonObject;
import io.vertx.ext.web.Router;
import io.vertx.ext.web.RoutingContext;
import io.vertx.ext.web.handler.BodyHandler;
import io.vertx.ext.web.handler.StaticHandler;
import test.orchestra.players.PlayerRoutes;

public class MainVerticle extends AbstractVerticle {
  private static final String API = "/api/v1";

  @Override
  public void start(Promise<Void> started) {
    vertx.createHttpServer().requestHandler(routes()).listen(8080, "127.0.0.1").<Void>mapEmpty().onComplete(started);
  }

  public Router routes() {
    Router router = Router.router(vertx);
    router.route().handler(BodyHandler.create().setDeleteUploadedFilesOnEnd(true));

    router.get("/").handler(ctx -> ctx.end("orchestra"));
    router.route("/echo").handler(ctx -> ctx.end(ctx.request().method().name()));
    router.route(HttpMethod.PUT, "/tempo").handler(MainVerticle::done);
    router.route().path("/volume").method(HttpMethod.GET).method(HttpMethod.POST).handler(MainVerticle::done);
    router.head("/probe").handler(MainVerticle::done);
    router.options("/probe").handler(MainVerticle::done);
    router.trace("/trace").handler(MainVerticle::done);
    router.connect("/tunnel").handler(MainVerticle::done);
    router.route(HttpMethod.valueOf("PURGE"), "/cache").handler(MainVerticle::done);
    router.get("/flights/:from-:to").handler(ctx -> ctx.json(new JsonObject().put("from", ctx.pathParam("from")).put("to", ctx.pathParam("to"))));
    router.get("/scores/*").handler(ctx -> ctx.end("score"));
    router.getWithRegex("\\/seats\\/(?<row>[a-z])(?<no>[0-9]+)").handler(ctx -> ctx.end(ctx.pathParam("row")));
    router.get("/programme").produces("application/json").respond(ctx -> io.vertx.core.Future.succeededFuture(new JsonObject().put("title", "Winter")));
    router.route("/assets/*").handler(StaticHandler.create("webroot"));

    // Routers below a prefix.
    router.route(API + "/players/*").subRouter(new PlayerRoutes().router(vertx));
    Router admin = Router.router(vertx);
    admin.route().handler(MainVerticle::login);
    admin.delete("/concerts/:concertId").handler(MainVerticle::done);
    router.route("/admin/*").subRouter(admin);

    router.get("/private/rota").handler(MainVerticle::login).handler(MainVerticle::done);
    for (String hall : new String[] {"north", "south"}) {
      router.get("/halls/" + hall).handler(MainVerticle::done);
    }
    router.post(System.getenv("APP_HOOK_PATH")).handler(MainVerticle::done);
    router.errorHandler(500, ctx -> ctx.response().setStatusCode(500).end("broken"));
    return router;
  }

  static void done(RoutingContext ctx) {
    ctx.response().setStatusCode(204).end();
  }

  static void login(RoutingContext ctx) {
    if ("Bearer letmein".equals(ctx.request().getHeader("Authorization"))) {
      ctx.next();
    } else {
      ctx.response().setStatusCode(401).putHeader("WWW-Authenticate", "Bearer").end();
    }
  }
}
