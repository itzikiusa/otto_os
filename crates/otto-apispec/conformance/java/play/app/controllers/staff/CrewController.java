package controllers.staff;

import java.util.Map;
import play.libs.Json;
import play.mvc.Controller;
import play.mvc.Result;
import play.mvc.Security;

@Security.Authenticated(Badge.class)
public class CrewController extends Controller {
  public Result all() {
    return ok(Json.toJson(new String[] {"Ann"}));
  }

  public Result hours(String name) {
    return ok(Json.toJson(Map.of("hours", 38.5)));
  }

  public Result dismiss(String name) {
    return noContent();
  }
}
