package test.skydive.jumps;

import java.util.Map;
import org.springframework.web.bind.annotation.RestController;
import reactor.core.publisher.Mono;

@RestController
public class PlaneController implements PlaneApi {
  @Override
  public Mono<Map<String, Integer>> seats(String tail) {
    return Mono.just(Map.of(tail, 14));
  }

  @Override
  public Mono<Void> refuel(String tail) {
    return Mono.empty();
  }
}
