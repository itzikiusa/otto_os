package test.reef.login;

import jakarta.ws.rs.container.ContainerRequestContext;
import jakarta.ws.rs.container.ContainerRequestFilter;
import jakarta.ws.rs.core.HttpHeaders;
import jakarta.ws.rs.core.Response;
import jakarta.ws.rs.ext.Provider;

@Provider
@LoginNeeded
public class TokenFilter implements ContainerRequestFilter {
  @Override
  public void filter(ContainerRequestContext context) {
    if (!"Bearer letmein".equals(context.getHeaderString(HttpHeaders.AUTHORIZATION))) {
      context.abortWith(Response.status(Response.Status.UNAUTHORIZED).header(HttpHeaders.WWW_AUTHENTICATE, "Bearer").build());
    }
  }
}
