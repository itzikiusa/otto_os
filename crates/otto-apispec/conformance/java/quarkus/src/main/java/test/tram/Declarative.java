package test.tram;

import io.quarkus.vertx.web.Body;
import io.quarkus.vertx.web.Param;
import io.quarkus.vertx.web.Route;
import io.quarkus.vertx.web.RouteBase;
import io.vertx.ext.web.RoutingContext;

/** Reactive routes live beside the REST path, below the HTTP root only. */
@RouteBase(path = "live", produces = "application/json")
public class Declarative {
  @Route(path = "/position/:car", methods = Route.HttpMethod.GET)
  Stop position(@Param String car) {
    return StopResource.stop(1);
  }

  @Route(path = "/position", methods = Route.HttpMethod.POST)
  Stop move(@Body Stop stop) {
    return stop;
  }

  @Route(methods = Route.HttpMethod.GET)
  void heartbeat(RoutingContext context) {
    context.response().end("ok");
  }
}
