package test.reef.resources;

import jakarta.ws.rs.GET;
import jakarta.ws.rs.HEAD;
import jakarta.ws.rs.OPTIONS;
import jakarta.ws.rs.Path;
import jakarta.ws.rs.core.Response;

/** The annotations of the methods live on the interface. */
public interface StatusApi {
  @GET
  @Path("up")
  String up();

  @HEAD
  @Path("probe")
  Response probe();

  @OPTIONS
  @Path("probe")
  Response options();
}
