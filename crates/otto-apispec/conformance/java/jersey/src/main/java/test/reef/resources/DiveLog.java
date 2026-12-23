package test.reef.resources;

import jakarta.ws.rs.GET;
import jakarta.ws.rs.POST;
import jakarta.ws.rs.Path;
import jakarta.ws.rs.PathParam;
import jakarta.ws.rs.Produces;

@Produces("text/plain")
public class DiveLog {
  @GET
  public String all() {
    return "dives";
  }

  @POST
  @Path("{day}")
  public String log(@PathParam("day") String day) {
    return day;
  }
}
