package test.reef.resources;

import jakarta.ws.rs.*;
import jakarta.ws.rs.core.MediaType;
import jakarta.ws.rs.core.Response;
import jakarta.ws.rs.core.UriBuilder;
import java.io.InputStream;
import java.util.List;
import java.util.Map;
import org.glassfish.jersey.media.multipart.FormDataContentDisposition;
import org.glassfish.jersey.media.multipart.FormDataParam;
import test.reef.login.LoginNeeded;
import test.reef.model.Coral;

@Path(CoralResource.ROOT)
@Produces(MediaType.APPLICATION_JSON)
@Consumes(MediaType.APPLICATION_JSON)
public class CoralResource {
  static final String ROOT = "/corals";

  @GET
  public List<Coral> list(@QueryParam("species") String species, @QueryParam("limit") @DefaultValue("10") int limit, @BeanParam Client client) {
    return List.of(new Coral(limit, species + client.trace + client.theme, 3.5, List.of(new Coral.Sighting("Ann", 2))));
  }

  @POST
  @LoginNeeded
  public Response add(Coral coral) {
    return Response.created(UriBuilder.fromPath("corals/{id}").build(coral.getId())).entity(coral).build();
  }

  @GET
  @Path("{id: \\d+}")
  public Coral one(@PathParam("id") long id) {
    if (id == 0) {
      throw new NotFoundException();
    }
    return new Coral(id, "staghorn", 2.5, List.of(new Coral.Sighting("Bo", 1)));
  }

  @PUT
  @Path("{id: \\d+}")
  public Coral replace(@PathParam("id") long id, Coral coral) {
    return coral;
  }

  @PATCH
  @Path("{id: \\d+}/depth")
  @Consumes(MediaType.APPLICATION_FORM_URLENCODED)
  public Map<String, Double> depth(@PathParam("id") long id, @FormParam("depth") double depth) {
    return Map.of("depth", depth);
  }

  @DELETE
  @Path("{id: \\d+}")
  @LoginNeeded
  public void remove(@PathParam("id") long id) {}

  @POST
  @Path("{id}/photo")
  @Consumes(MediaType.MULTIPART_FORM_DATA)
  public Response photo(@PathParam("id") long id, @FormDataParam("photo") InputStream data, @FormDataParam("photo") FormDataContentDisposition about, @FormDataParam("note") String note) {
    return Response.status(201).entity(Map.of("name", about.getFileName(), "note", String.valueOf(note))).build();
  }

  /** A sub-resource locator: the paths below come from DiveLog. */
  @Path("{id}/dives")
  public DiveLog dives(@PathParam("id") long id) {
    return new DiveLog();
  }

  public static class Client {
    @HeaderParam("X-Trace-Id") String trace;
    @CookieParam("theme") String theme;
  }
}
