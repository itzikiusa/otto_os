package test.tram;

import jakarta.ws.rs.GET;
import jakarta.ws.rs.HEAD;
import jakarta.ws.rs.OPTIONS;
import jakarta.ws.rs.Path;
import jakarta.ws.rs.Produces;
import jakarta.ws.rs.core.MediaType;
import jakarta.ws.rs.core.Response;

public interface TimetableApi {
  @GET
  @Path("{line}/{day:[a-z]+}")
  @Produces(MediaType.TEXT_PLAIN)
  String day(String line, String day);

  @HEAD
  Response probe();

  @OPTIONS
  Response options();
}
