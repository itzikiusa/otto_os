package test.apiary;

import io.micronaut.http.HttpRequest;
import io.micronaut.http.HttpResponse;
import io.micronaut.http.MediaType;
import io.micronaut.http.annotation.*;
import io.micronaut.security.annotation.Secured;

@Controller
@Secured("isAnonymous()")
public class MiscController {
  @Get(uris = {"/", "/home"}, produces = MediaType.TEXT_PLAIN)
  String home() {
    return "bees";
  }

  @Head("/probe")
  HttpResponse<?> probe() {
    return HttpResponse.noContent();
  }

  @Options("/probe")
  HttpResponse<?> options() {
    return HttpResponse.noContent();
  }

  @Trace("/trace")
  HttpResponse<?> trace() {
    return HttpResponse.noContent();
  }

  @CustomHttpMethod(method = "REPORT", value = "/report")
  HttpResponse<?> report() {
    return HttpResponse.noContent();
  }

  @Get(value = "/files/{+path}", produces = MediaType.TEXT_PLAIN)
  String files(String path) {
    return path;
  }

  @Get(value = "/seasons/{year:4}{/month}", produces = MediaType.TEXT_PLAIN)
  String season(String year, @io.micronaut.core.annotation.Nullable String month) {
    return year + month;
  }

  @Get(value = "/feed", processes = MediaType.TEXT_EVENT_STREAM)
  org.reactivestreams.Publisher<String> feed(HttpRequest<?> request) {
    return reactor.core.publisher.Flux.just("x");
  }

  @Post("${APP_HOOK_PATH}")
  HttpResponse<?> hook() {
    return HttpResponse.noContent();
  }

  @io.micronaut.http.annotation.Error(status = io.micronaut.http.HttpStatus.NOT_FOUND)
  HttpResponse<?> missing() {
    return HttpResponse.notFound();
  }
}
