package test.reef;

import jakarta.ws.rs.ApplicationPath;
import jakarta.ws.rs.HttpMethod;
import jakarta.ws.rs.core.Response;
import org.glassfish.jersey.jackson.JacksonFeature;
import org.glassfish.jersey.media.multipart.MultiPartFeature;
import org.glassfish.jersey.process.Inflector;
import jakarta.ws.rs.container.ContainerRequestContext;
import org.glassfish.jersey.server.ResourceConfig;
import org.glassfish.jersey.server.model.Resource;
import test.reef.login.TokenFilter;

@ApplicationPath("reef")
public class ReefApplication extends ResourceConfig {
  public ReefApplication() {
    packages("test.reef.resources");
    register(JacksonFeature.class);
    register(MultiPartFeature.class);
    register(TokenFilter.class);

    // The programmatic resource API.
    Resource.Builder tides = Resource.builder("tides");
    tides.addMethod(HttpMethod.GET).produces("text/plain").handledBy(new Tide());
    tides.addChildResource("{day}").addMethod(HttpMethod.DELETE).handledBy(new Tide());
    registerResources(tides.build());

    Resource.Builder hook = Resource.builder(System.getenv("APP_HOOK_PATH"));
    hook.addMethod(HttpMethod.POST).handledBy(new Tide());
    registerResources(hook.build());
  }

  static final class Tide implements Inflector<ContainerRequestContext, Response> {
    @Override
    public Response apply(ContainerRequestContext context) {
      return Response.ok("high").build();
    }
  }
}
