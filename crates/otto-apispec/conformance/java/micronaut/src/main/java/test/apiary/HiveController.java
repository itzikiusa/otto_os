package test.apiary;

import io.micronaut.core.annotation.Nullable;
import io.micronaut.http.HttpResponse;
import io.micronaut.http.HttpStatus;
import io.micronaut.http.MediaType;
import io.micronaut.http.annotation.*;
import io.micronaut.http.multipart.CompletedFileUpload;
import io.micronaut.security.annotation.Secured;
import io.micronaut.security.rules.SecurityRule;
import java.util.List;
import java.util.Map;
import reactor.core.publisher.Mono;

@Secured(SecurityRule.IS_ANONYMOUS)
@Controller("${api.root}/hives")
public class HiveController {
  @Get
  public List<Hive> index(@QueryValue(defaultValue = "1") int page, @Nullable @QueryValue("q") String text, @Nullable @Header("X-Trace-Id") String trace, @Nullable @CookieValue String theme) {
    return List.of(new Hive(page, text + trace + theme, 10, 2.5, List.of(new Hive.Queen("blue", true))));
  }

  @Get("/{id}")
  public HttpResponse<Hive> show(long id) {
    return id == 0 ? HttpResponse.notFound() : HttpResponse.ok(new Hive(id, "north", 10, 2.5, List.of(new Hive.Queen("blue", true))));
  }

  /** The query template of RFC 6570. */
  @Get("/search{?name,max}")
  public Map<String, String> search(@Nullable String name, @Nullable Integer max) {
    return Map.of("name", name + max);
  }

  @Post
  @Secured(SecurityRule.IS_AUTHENTICATED)
  @Status(HttpStatus.CREATED)
  public Mono<Hive> save(@Body Hive hive) {
    return Mono.just(hive);
  }

  @Put("/{id}")
  public Hive update(long id, @Body Hive hive) {
    return hive;
  }

  /** Without @Body the arguments are fields of the body. */
  @Patch("/{id}/name")
  public Map<String, String> rename(long id, String name) {
    return Map.of("name", name);
  }

  @Delete("/{id}")
  @Secured({"ROLE_KEEPER", "ROLE_OWNER"})
  public HttpResponse<?> delete(long id) {
    return HttpResponse.noContent();
  }

  @Post(value = "/{id}/photo", consumes = MediaType.MULTIPART_FORM_DATA, produces = MediaType.TEXT_PLAIN)
  public String photo(long id, CompletedFileUpload photo, @Nullable @Part String note) {
    return photo.getFilename() + note;
  }
}
