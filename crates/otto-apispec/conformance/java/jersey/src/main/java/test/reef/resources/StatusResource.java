package test.reef.resources;

import jakarta.ws.rs.Path;
import jakarta.ws.rs.core.Response;

@Path("status")
public class StatusResource implements StatusApi {
  @Override
  public String up() {
    return "up";
  }

  @Override
  public Response probe() {
    return Response.noContent().build();
  }

  @Override
  public Response options() {
    return Response.noContent().build();
  }

  @PURGE
  @Path("/cache/")
  public void purge() {}

  @jakarta.ws.rs.GET
  @Path("files/{path: .*}")
  public String files(@jakarta.ws.rs.PathParam("path") String path) {
    return path;
  }
}
