package test.skydive.jumps;

import java.util.Map;
import org.springframework.web.bind.annotation.PathVariable;
import org.springframework.web.service.annotation.GetExchange;
import org.springframework.web.service.annotation.HttpExchange;
import org.springframework.web.service.annotation.PostExchange;
import reactor.core.publisher.Mono;

/** The same interface serves an HTTP client and the controller that implements it. */
@HttpExchange("/api/planes")
public interface PlaneApi {
  @GetExchange("/{tail}")
  Mono<Map<String, Integer>> seats(@PathVariable("tail") String tail);

  @PostExchange("/{tail}/refuel")
  Mono<Void> refuel(@PathVariable("tail") String tail);
}
