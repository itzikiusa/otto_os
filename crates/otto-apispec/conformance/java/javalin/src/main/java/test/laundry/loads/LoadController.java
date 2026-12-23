package test.laundry.loads;

import io.javalin.http.Context;
import io.javalin.http.HttpStatus;
import io.javalin.http.NotFoundResponse;
import java.util.List;
import java.util.Map;

public class LoadController {
  public static void list(Context ctx) {
    String owner = ctx.queryParam("owner");
    int page = ctx.queryParamAsClass("page", Integer.class).getOrDefault(1);
    ctx.header("X-Seen", ctx.header("X-Trace-Id") + ctx.cookie("theme"));
    ctx.json(List.of(sample(page, owner)));
  }

  public static void create(Context ctx) {
    Load load = ctx.bodyAsClass(Load.class);
    ctx.status(HttpStatus.CREATED).json(load);
  }

  public static void show(Context ctx) {
    long id = ctx.pathParamAsClass("load-id", Long.class).get();
    if (id == 0) throw new NotFoundResponse("no such load");
    ctx.json(sample(id, "Ann"));
  }

  public static void replace(Context ctx) {
    var load = ctx.bodyValidator(Load.class).check(l -> l.kilos() > 0, "kilos").get();
    ctx.json(load);
  }

  public static void weigh(Context ctx) {
    ctx.json(Map.of("kilos", Double.valueOf(ctx.formParam("kilos"))));
  }

  public static void photo(Context ctx) {
    var photo = ctx.uploadedFile("photo");
    ctx.status(201).result(photo == null ? "" : photo.filename());
  }

  static Load sample(long id, String owner) {
    return new Load(id, owner, 4.5, true, List.of(new Load.Item("shirt", 3)));
  }
}
