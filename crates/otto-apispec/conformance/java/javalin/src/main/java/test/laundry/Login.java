package test.laundry;

import io.javalin.http.Context;
import io.javalin.http.Header;
import io.javalin.http.UnauthorizedResponse;

final class Login {
  static void needed(Context ctx) {
    if (!"Bearer letmein".equals(ctx.header(Header.AUTHORIZATION))) {
      ctx.header(Header.WWW_AUTHENTICATE, "Bearer");
      throw new UnauthorizedResponse();
    }
  }
}
