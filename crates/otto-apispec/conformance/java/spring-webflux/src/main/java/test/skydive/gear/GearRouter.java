package test.skydive.gear;

import static org.springframework.web.reactive.function.server.RequestPredicates.*;
import static org.springframework.web.reactive.function.server.RouterFunctions.nest;
import static org.springframework.web.reactive.function.server.RouterFunctions.route;

import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;
import org.springframework.http.MediaType;
import org.springframework.web.reactive.function.server.RouterFunction;
import org.springframework.web.reactive.function.server.RouterFunctions;
import org.springframework.web.reactive.function.server.ServerResponse;
import test.skydive.LoginFilter;

@Configuration
public class GearRouter {
  private static final String PACKED = "/packed";

  @Bean
  RouterFunction<ServerResponse> gearRoutes(GearHandler handler) {
    return RouterFunctions.route()
        .path("/gear", b -> b
            .GET("", handler::list)
            .GET("/{serial}", accept(MediaType.APPLICATION_JSON), handler::show)
            .nest(accept(MediaType.ALL), n -> n.GET(PACKED + "/today", handler::list))
            .POST(handler::add))
        .build();
  }

  /** The older static style, with a filter as login. */
  @Bean
  RouterFunction<ServerResponse> lockerRoutes(GearHandler handler) {
    return nest(path("/lockers"),
        route(GET("/{no}"), handler::show)
            .andRoute(DELETE("/{no}"), request -> ServerResponse.noContent().build())
            .andRoute(PUT("/{no}/key").and(contentType(MediaType.APPLICATION_FORM_URLENCODED)), handler::key))
        .filter(new LoginFilter());
  }
}
