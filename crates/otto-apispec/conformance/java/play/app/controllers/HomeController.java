package controllers;

import java.util.List;
import play.libs.Json;
import play.mvc.Controller;
import play.mvc.Result;

public class HomeController extends Controller {
  public Result index() {
    return ok("workshop");
  }

  public Result probe() {
    return noContent();
  }

  public Result text(String text) {
    return ok(text);
  }

  public Result search(String q, List<String> tag) {
    return ok(Json.newObject().put("q", q).put("tags", tag.size()));
  }
}
