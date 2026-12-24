package test.laundry.loads;

import io.javalin.apibuilder.CrudHandler;
import io.javalin.http.Context;
import java.util.Map;

public class MachineController implements CrudHandler {
  @Override
  public void getAll(Context ctx) {
    ctx.json(new String[] {"m1"});
  }

  @Override
  public void getOne(Context ctx, String id) {
    ctx.json(Map.of("id", id));
  }

  @Override
  public void create(Context ctx) {
    ctx.status(201);
  }

  @Override
  public void update(Context ctx, String id) {
    ctx.status(204);
  }

  @Override
  public void delete(Context ctx, String id) {
    ctx.status(204);
  }
}
