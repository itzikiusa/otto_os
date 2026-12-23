package test.vineyard.config;

import java.util.List;

import org.springframework.stereotype.Component;
import org.springframework.web.servlet.function.ServerRequest;
import org.springframework.web.servlet.function.ServerResponse;

@Component
public class PressHandler {
  public ServerResponse all(ServerRequest request) {
    return ServerResponse.ok().body(List.of());
  }

  public ServerResponse one(ServerRequest request) {
    return ServerResponse.ok().body(new Run(request.pathVariable("pressId"), 0));
  }

  public ServerResponse run(ServerRequest request) throws Exception {
    return ServerResponse.accepted().body(request.body(Run.class));
  }

  public ServerResponse remove(ServerRequest request) {
    return ServerResponse.noContent().build();
  }

  public record Run(String press, int litres) {}
}
