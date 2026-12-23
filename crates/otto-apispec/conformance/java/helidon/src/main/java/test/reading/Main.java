package test.reading;

import io.helidon.http.Method;
import io.helidon.http.HeaderNames;
import io.helidon.http.PathMatchers;
import io.helidon.http.Status;
import io.helidon.webserver.WebServer;
import io.helidon.webserver.http.HttpRouting;
import io.helidon.webserver.http.ServerRequest;
import io.helidon.webserver.http.ServerResponse;
import io.helidon.webserver.staticcontent.StaticContentFeature;

public final class Main {
  static final String API = "/api";

  public static void main(String[] args) {
    WebServer.builder().port(8080).routing(Main::routing).build().start();
  }

  static void routing(HttpRouting.Builder routing) {
    routing.get("/", (req, res) -> res.send("reading room"))
        .any("/echo", (req, res) -> res.send(req.prologue().method().text()))
        .head("/probe", Main::done)
        .options("/probe", Main::done)
        .trace("/trace", Main::done)
        .route(Method.PUT, "/clock", Main::done)
        .route(Method.create("PURGE"), PathMatchers.exact("/cache"), Main::done)
        .get("/seats/{row}-{no}", (req, res) -> res.send(req.path().pathParameters().get("row")))
        .get("/files/{+path}", (req, res) -> res.send(req.path().pathParameters().get("path")))
        .get("/shelves/{code:[a-z]+}", (req, res) -> res.send(req.path().pathParameters().get("code")))
        .get("/anything/*", Main::done)
        .register(API + "/readers", new ReaderService())
        .register("/admin", rules -> rules
            .any(Main::login)
            .delete("/cards/{cardId}", Main::done)
            .post("/reset", Main::done))
        .register("/web", StaticContentFeature.createService(io.helidon.webserver.staticcontent.ClasspathHandlerConfig.create("web")))
        .post(System.getenv("APP_HOOK_PATH"), Main::done);
    for (String room : new String[] {"east", "west"}) {
      routing.get("/rooms/" + room, Main::done);
    }
  }

  static void done(ServerRequest req, ServerResponse res) {
    res.status(Status.NO_CONTENT_204).send();
  }

  static void login(ServerRequest req, ServerResponse res) {
    if (req.headers().first(HeaderNames.AUTHORIZATION).filter("Bearer letmein"::equals).isPresent()) {
      res.next();
    } else {
      res.status(Status.UNAUTHORIZED_401).header("WWW-Authenticate", "Bearer").send();
    }
  }
}
