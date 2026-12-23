package controllers.staff;

import java.util.Optional;
import play.mvc.Http;
import play.mvc.Result;
import play.mvc.Security;

public class Badge extends Security.Authenticator {
  @Override
  public Optional<String> getUsername(Http.Request request) {
    return request.header("Authorization").filter("Bearer letmein"::equals).map(t -> "boss");
  }

  @Override
  public Result onUnauthorized(Http.Request request) {
    return unauthorized("badge needed");
  }
}
