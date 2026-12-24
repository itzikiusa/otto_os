package test.skydive.jumps;

import jakarta.validation.Valid;
import java.time.Duration;
import java.util.List;
import org.springframework.http.HttpStatus;
import org.springframework.http.MediaType;
import org.springframework.http.ResponseEntity;
import org.springframework.http.codec.multipart.FilePart;
import org.springframework.web.bind.annotation.*;
import org.springframework.web.server.ResponseStatusException;
import org.springframework.web.server.ServerWebExchange;
import reactor.core.publisher.Flux;
import reactor.core.publisher.Mono;

@RestController
@RequestMapping(path = JumpController.BASE, produces = MediaType.APPLICATION_JSON_VALUE)
public class JumpController {
  static final String BASE = "/api/jumps";

  @GetMapping
  public Flux<Jump> all(@RequestParam(required = false) String jumper, @RequestParam(defaultValue = "0") int page,
      @RequestHeader(name = "X-Trace-Id", required = false) String trace, @CookieValue(name = "theme", required = false) String theme) {
    return Flux.just(new Jump(page, jumper + trace + theme, 4000, List.of("Ann"), Jump.Kind.SOLO));
  }

  @GetMapping("/{id}")
  public Mono<ResponseEntity<Jump>> one(@PathVariable long id) {
    return Mono.just(new Jump(id, "Ann", 4000, List.of("Ann"), Jump.Kind.TANDEM)).filter(j -> id != 0).map(ResponseEntity::ok)
        .defaultIfEmpty(ResponseEntity.notFound().build());
  }

  @PostMapping
  @ResponseStatus(HttpStatus.CREATED)
  public Mono<Jump> create(@Valid @RequestBody Mono<Jump> jump) {
    return jump;
  }

  @PutMapping("/{id}")
  public Mono<Jump> replace(@PathVariable long id, @RequestBody Jump jump) {
    return id == 0 ? Mono.error(new ResponseStatusException(HttpStatus.NOT_FOUND)) : Mono.just(jump);
  }

  @DeleteMapping("/{id}")
  public Mono<Void> remove(@PathVariable long id, ServerWebExchange exchange) {
    exchange.getResponse().setStatusCode(HttpStatus.NO_CONTENT);
    return exchange.getResponse().setComplete();
  }

  @PostMapping(path = "/{id}/video", consumes = MediaType.MULTIPART_FORM_DATA_VALUE)
  @ResponseStatus(HttpStatus.ACCEPTED)
  public Mono<String> video(@PathVariable long id, @RequestPart("video") FilePart video, @RequestPart(name = "note", required = false) String note) {
    return Mono.just("\"" + video.filename() + note + "\"");
  }

  @GetMapping(path = {"/live", "/stream"}, produces = MediaType.TEXT_EVENT_STREAM_VALUE)
  public Flux<Jump> live() {
    return Flux.<Jump>empty().delaySubscription(Duration.ofMillis(1));
  }
}
