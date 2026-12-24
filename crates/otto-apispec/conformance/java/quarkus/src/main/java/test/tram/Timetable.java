package test.tram;

import jakarta.ws.rs.Path;
import jakarta.ws.rs.POST;
import jakarta.ws.rs.core.Response;

/** The methods inherit their annotations from the interface. */
@Path("timetable")
public class Timetable implements TimetableApi {
  @Override
  public String day(String line, String day) {
    return line + day;
  }

  @Override
  public Response probe() {
    return Response.noContent().build();
  }

  @Override
  public Response options() {
    return Response.noContent().build();
  }

  @POST
  @Path("import")
  public Response load() {
    return Response.accepted().build();
  }
}
