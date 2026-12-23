package test.ferryline.resources;

import jakarta.ws.rs.FormParam;
import jakarta.ws.rs.GET;
import jakarta.ws.rs.POST;
import jakarta.ws.rs.Path;
import jakarta.ws.rs.PathParam;
import jakarta.ws.rs.Produces;
import jakarta.ws.rs.core.MediaType;
import java.net.URI;
import jakarta.ws.rs.core.Response;

@Path("harbours/{harbour}")
@Produces(MediaType.TEXT_PLAIN)
public class HarbourResource {
  @GET
  @Path("weather/{day: [0-9]{4}-[0-9]{2}}")
  public String weather(@PathParam("harbour") String harbour, @PathParam("day") String day) {
    return harbour + day;
  }

  @POST
  @Path("bookings")
  public Response book(@FormParam("name") String name) {
    return Response.seeOther(URI.create("/line/api/harbours/" + name)).build();
  }
}
