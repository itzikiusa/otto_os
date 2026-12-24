package controllers;

import com.fasterxml.jackson.databind.JsonNode;
import jakarta.inject.Inject;
import java.util.List;
import java.util.Optional;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CompletionStage;
import models.Tool;
import play.data.DynamicForm;
import play.data.FormFactory;
import play.libs.Files.TemporaryFile;
import play.libs.Json;
import play.mvc.BodyParser;
import play.mvc.Controller;
import play.mvc.Http;
import play.mvc.Result;

public class ToolController extends Controller {
  private final FormFactory forms;

  @Inject
  public ToolController(FormFactory forms) {
    this.forms = forms;
  }

  public Result list(Http.Request request, Integer page, Optional<String> kind) {
    String trace = request.header("X-Trace-Id").orElse("");
    String theme = request.cookie("theme").map(Http.Cookie::value).orElse("");
    return ok(Json.toJson(List.of(sample(page, kind.orElse("any"))))).withHeader("X-Seen", trace + theme);
  }

  public Result show(Long id) {
    if (id == 0) return notFound("no such tool");
    return ok(Json.toJson(sample(id, "plane")));
  }

  @BodyParser.Of(BodyParser.Json.class)
  public CompletionStage<Result> create(Http.Request request) {
    Tool tool = Json.fromJson(request.body().asJson(), Tool.class);
    return CompletableFuture.completedFuture(created(Json.toJson(tool)));
  }

  public Result replace(Http.Request request, Long id) {
    JsonNode json = request.body().asJson();
    if (json == null || !json.path("name").isTextual()) return badRequest(Json.newObject().put("error", "name"));
    return ok(Json.newObject().put("name", json.get("name").asText()));
  }

  public Result move(Http.Request request, Long id) {
    DynamicForm form = forms.form().bindFromRequest(request);
    return ok(Json.newObject().put("shelf", form.get("shelf")));
  }

  public Result remove(Long id) {
    return noContent();
  }

  public Result photo(Http.Request request, Long id) {
    Http.MultipartFormData<TemporaryFile> body = request.body().asMultipartFormData();
    Http.MultipartFormData.FilePart<TemporaryFile> photo = body == null ? null : body.getFile("photo");
    return photo == null ? badRequest("photo missing") : created(photo.getFilename());
  }

  static Tool sample(long id, String name) {
    return new Tool(id, name, 3, List.of(new Tool.Part("blade", true)));
  }
}
