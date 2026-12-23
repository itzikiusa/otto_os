package test.reading;

import io.helidon.common.parameters.Parameters;
import io.helidon.http.HeaderNames;
import io.helidon.http.Status;
import io.helidon.webserver.http.HttpRules;
import io.helidon.webserver.http.HttpService;
import io.helidon.webserver.http.ServerRequest;
import io.helidon.webserver.http.ServerResponse;
import jakarta.json.Json;
import java.util.List;

class ReaderService implements HttpService {
  @Override
  public void routing(HttpRules rules) {
    rules.get("/", this::list)
        .post("/", this::create)
        .get("/{readerId}", this::show)
        .put("/{readerId}", this::replace)
        .patch("/{readerId}/name", this::rename);
  }

  private void list(ServerRequest req, ServerResponse res) {
    String name = req.query().first("name").orElse("any");
    int page = req.query().first("page").map(Integer::parseInt).orElse(1);
    res.header("X-Seen", req.headers().first(HeaderNames.create("X-Trace-Id")).orElse("") + req.headers().cookies().first("theme").orElse(""));
    res.send(List.of(new Reader(page, name, 7, List.of(new Reader.Loan("Dune", true)))));
  }

  private void create(ServerRequest req, ServerResponse res) {
    Reader reader = req.content().as(Reader.class);
    res.status(Status.CREATED_201).send(reader);
  }

  private void show(ServerRequest req, ServerResponse res) {
    String id = req.path().pathParameters().get("readerId");
    if (id.equals("0")) {
      res.status(404).send("no such reader");
      return;
    }
    res.send(new Reader(1, id, 7, List.of(new Reader.Loan("Dune", true))));
  }

  private void replace(ServerRequest req, ServerResponse res) {
    res.send(req.content().as(Reader.class));
  }

  private void rename(ServerRequest req, ServerResponse res) {
    Parameters form = req.content().as(Parameters.class);
    res.send(Json.createObjectBuilder().add("name", form.first("name").orElse("")).build());
  }
}
