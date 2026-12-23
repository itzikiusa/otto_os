package test.skydive.gear;

import java.net.URI;
import java.util.List;
import org.springframework.stereotype.Component;
import org.springframework.web.reactive.function.server.ServerRequest;
import org.springframework.web.reactive.function.server.ServerResponse;
import reactor.core.publisher.Mono;

@Component
public class GearHandler {
  public record Rig(String serial, double kilos, boolean reserve) {}

  public Mono<ServerResponse> list(ServerRequest request) {
    double kilos = request.queryParam("kilos").map(Double::valueOf).orElse(1.5);
    return ServerResponse.ok().bodyValue(List.of(new Rig("R1", kilos, true)));
  }

  public Mono<ServerResponse> show(ServerRequest request) {
    String serial = request.pathVariables().values().iterator().next();
    if (serial.equals("0")) {
      return ServerResponse.notFound().build();
    }
    return ServerResponse.ok().bodyValue(new Rig(serial, 2.5, false));
  }

  public Mono<ServerResponse> add(ServerRequest request) {
    return request.bodyToMono(Rig.class).flatMap(rig -> ServerResponse.created(URI.create("/gear/" + rig.serial())).bodyValue(rig));
  }

  public Mono<ServerResponse> key(ServerRequest request) {
    return request.formData().flatMap(form -> ServerResponse.accepted().bodyValue(java.util.Map.of("key", String.valueOf(form.getFirst("key")))));
  }
}
