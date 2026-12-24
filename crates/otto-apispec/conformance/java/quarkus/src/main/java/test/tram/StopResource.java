package test.tram;

import io.smallrye.mutiny.Uni;
import jakarta.annotation.security.RolesAllowed;
import jakarta.validation.Valid;
import jakarta.ws.rs.*;
import jakarta.ws.rs.core.MediaType;
import java.net.URI;
import java.util.List;
import org.eclipse.microprofile.openapi.annotations.Operation;
import org.eclipse.microprofile.openapi.annotations.media.Content;
import org.eclipse.microprofile.openapi.annotations.media.Schema;
import org.eclipse.microprofile.openapi.annotations.responses.APIResponse;
import org.jboss.resteasy.reactive.ResponseStatus;
import org.jboss.resteasy.reactive.RestCookie;
import org.jboss.resteasy.reactive.RestForm;
import org.jboss.resteasy.reactive.RestHeader;
import org.jboss.resteasy.reactive.RestPath;
import org.jboss.resteasy.reactive.RestQuery;
import org.jboss.resteasy.reactive.RestResponse;
import org.jboss.resteasy.reactive.multipart.FileUpload;

@Path("/stops")
public class StopResource {
  @GET
  public List<Stop> list(@RestQuery String line, @RestQuery("max-count") @DefaultValue("20") int max, @RestHeader("X-Trace-Id") String trace, @RestCookie String theme) {
    return List.of(stop(max));
  }

  @GET
  @Path("/{id}")
  @APIResponse(responseCode = "200", content = @Content(mediaType = "application/json", schema = @Schema(implementation = Stop.class)))
  @APIResponse(responseCode = "404", description = "No such stop")
  public Uni<RestResponse<Stop>> one(long id) {
    return Uni.createFrom().item(id == 0 ? RestResponse.<Stop>notFound() : RestResponse.ok(stop(id)));
  }

  @POST
  @RolesAllowed("driver")
  @ResponseStatus(201)
  public Stop add(@Valid Stop stop) {
    return stop;
  }

  @PUT
  @Path("/{id}")
  @RolesAllowed("driver")
  @Operation(summary = "Replace a stop", deprecated = true)
  public RestResponse<Void> replace(@RestPath long id, Stop stop) {
    return RestResponse.seeOther(URI.create("/stops/" + id));
  }

  @PATCH
  @Path("/{id}/name")
  public String rename(long id, @FormParam("name") String name) {
    return name;
  }

  @DELETE
  @Path("/{id}")
  @RolesAllowed("driver")
  public void remove(long id) {}

  @POST
  @Path("/{id}/photo")
  @Consumes(MediaType.MULTIPART_FORM_DATA)
  public String photo(long id, @RestForm FileUpload photo, @RestForm String note) {
    return photo.fileName() + note;
  }

  static Stop stop(long id) {
    var stop = new Stop();
    stop.id = id;
    stop.name = "Pier";
    stop.lines = List.of("7");
    return stop;
  }
}
