package test.apiary;

import io.micronaut.context.ExecutionHandleLocator;
import io.micronaut.web.router.DefaultRouteBuilder;
import jakarta.inject.Inject;
import jakarta.inject.Singleton;

/** Routes in code instead of annotations. */
@Singleton
public class MoreRoutes extends DefaultRouteBuilder {
  public MoreRoutes(ExecutionHandleLocator locator, UriNamingStrategy naming) {
    super(locator, naming);
  }

  @Inject
  void routes(MiscHandler handler) {
    GET("/extra/{no}", handler, "show", String.class);
    DELETE("/extra/{no}", handler, "drop", String.class);
  }
}
