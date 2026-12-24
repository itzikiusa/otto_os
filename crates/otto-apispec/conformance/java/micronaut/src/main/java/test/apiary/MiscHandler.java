package test.apiary;

import io.micronaut.context.annotation.Executable;
import io.micronaut.http.HttpResponse;
import io.micronaut.security.annotation.Secured;
import jakarta.inject.Singleton;

@Singleton
@Secured("isAnonymous()")
public class MiscHandler {
  @Executable
  public String show(String no) {
    return no;
  }

  @Executable
  public HttpResponse<?> drop(String no) {
    return HttpResponse.noContent();
  }
}
