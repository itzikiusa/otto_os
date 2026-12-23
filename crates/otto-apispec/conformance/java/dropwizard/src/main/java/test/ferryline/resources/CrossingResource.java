package test.ferryline.resources;

import com.codahale.metrics.annotation.Timed;
import io.dropwizard.auth.Auth;
import io.dropwizard.jersey.PATCH;
import io.dropwizard.jersey.params.IntParam;
import jakarta.validation.Valid;
import jakarta.validation.constraints.NotNull;
import jakarta.ws.rs.*;
import jakarta.ws.rs.core.MediaType;
import jakarta.ws.rs.core.Response;
import java.io.InputStream;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import org.glassfish.jersey.media.multipart.FormDataContentDisposition;
import org.glassfish.jersey.media.multipart.FormDataParam;
import test.ferryline.Captain;
import test.ferryline.api.Crossing;

@Path("/crossings")
@Produces(MediaType.APPLICATION_JSON)
public class CrossingResource {
  @GET
  @Timed
  public List<Crossing> list(@QueryParam("ship") Optional<String> ship, @QueryParam("page") @DefaultValue("1") IntParam page, @HeaderParam("X-Trace-Id") String trace) {
    return List.of(sample(page.get(), ship.orElse("any") + trace));
  }

  @GET
  @Path("/{id}")
  public Optional<Crossing> one(@PathParam("id") long id) {
    return id == 0 ? Optional.empty() : Optional.of(sample(id, "Freya"));
  }

  @POST
  @Consumes(MediaType.APPLICATION_JSON)
  public Response create(@Auth Captain captain, @NotNull @Valid Crossing crossing) {
    return Response.status(Response.Status.CREATED).entity(crossing).build();
  }

  @PUT
  @Path("/{id}")
  public Crossing replace(@PathParam("id") long id, @Valid Crossing crossing) {
    return crossing;
  }

  @PATCH
  @Path("/{id}/ship")
  public Map<String, String> rename(@PathParam("id") long id, Map<String, String> changes) {
    return Map.of("ship", changes.getOrDefault("ship", "none"));
  }

  @DELETE
  @Path("/{id}")
  public void cancel(@Auth Captain captain, @PathParam("id") long id) {}

  @POST
  @Path("/{id}/manifest")
  @Consumes(MediaType.MULTIPART_FORM_DATA)
  public Map<String, String> manifest(@PathParam("id") long id, @FormDataParam("manifest") InputStream file, @FormDataParam("manifest") FormDataContentDisposition about) {
    return Map.of("name", about.getFileName());
  }

  static Crossing sample(long id, String ship) {
    return new Crossing(id, ship, 80, List.of(new Crossing.Stop("Oban", 1.5)));
  }
}
