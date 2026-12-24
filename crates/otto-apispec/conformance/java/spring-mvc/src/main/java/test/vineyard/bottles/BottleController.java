package test.vineyard.bottles;

import static org.springframework.http.MediaType.APPLICATION_JSON_VALUE;

import java.net.URI;
import java.util.List;
import java.util.UUID;

import jakarta.validation.Valid;

import org.springframework.http.HttpStatus;
import org.springframework.http.MediaType;
import org.springframework.http.ResponseEntity;
import org.springframework.web.bind.annotation.CookieValue;
import org.springframework.web.bind.annotation.DeleteMapping;
import org.springframework.web.bind.annotation.ExceptionHandler;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.ModelAttribute;
import org.springframework.web.bind.annotation.PatchMapping;
import org.springframework.web.bind.annotation.PathVariable;
import org.springframework.web.bind.annotation.PostMapping;
import org.springframework.web.bind.annotation.PutMapping;
import org.springframework.web.bind.annotation.RequestBody;
import org.springframework.web.bind.annotation.RequestHeader;
import org.springframework.web.bind.annotation.RequestMapping;
import org.springframework.web.bind.annotation.RequestParam;
import org.springframework.web.bind.annotation.RequestPart;
import org.springframework.web.bind.annotation.ResponseStatus;
import org.springframework.web.bind.annotation.RestController;
import org.springframework.web.multipart.MultipartFile;

import test.vineyard.Routes;
import test.vineyard.bottles.Bottle.Grape;

@RestController
@RequestMapping(path = Routes.BOTTLES, produces = APPLICATION_JSON_VALUE)
public class BottleController {
  @GetMapping
  public PageOf<Bottle> list(
      @RequestParam(defaultValue = "0") int page,
      @RequestParam(name = "per-page", required = false) Integer perPage,
      @RequestParam(required = false) List<Grape> grape,
      @RequestHeader(value = "X-Trace-Id", required = false) String trace,
      @CookieValue(name = "theme", required = false) String theme) {
    return new PageOf<>(List.of(), 0);
  }

  @GetMapping("/search")
  public List<Bottle> search(@ModelAttribute Filter filter) {
    return List.of();
  }

  @PostMapping(consumes = APPLICATION_JSON_VALUE)
  public ResponseEntity<Bottle> create(@Valid @RequestBody Bottle bottle) {
    return ResponseEntity.created(URI.create("/")).body(bottle);
  }

  @GetMapping(Routes.BY_ID)
  public ResponseEntity<Bottle> one(@PathVariable UUID bottleId) {
    return ResponseEntity.of(java.util.Optional.empty());
  }

  @PutMapping(Routes.BY_ID)
  public Bottle replace(@PathVariable("bottleId") UUID id, @RequestBody Bottle bottle) {
    return bottle;
  }

  @PatchMapping(value = Routes.BY_ID, consumes = "application/merge-patch+json")
  public Bottle patch(@PathVariable UUID bottleId, @RequestBody Bottle bottle) {
    return bottle;
  }

  @DeleteMapping(Routes.BY_ID)
  @ResponseStatus(HttpStatus.NO_CONTENT)
  public void remove(@PathVariable UUID bottleId) {}

  @PostMapping(path = Routes.BY_ID + "/label", consumes = MediaType.MULTIPART_FORM_DATA_VALUE)
  @ResponseStatus(HttpStatus.CREATED)
  public Label label(@PathVariable UUID bottleId, @RequestPart("file") MultipartFile file, @RequestParam String caption) {
    return new Label(file.getOriginalFilename(), caption);
  }

  @GetMapping("/vintages/{year:[0-9]{4}}")
  public List<Bottle> vintage(@PathVariable int year) {
    return List.of();
  }

  @GetMapping(path = "/ratings", version = "1")
  public List<Integer> ratings() {
    return List.of();
  }

  @GetMapping("/files/{*rest}")
  public String file(@PathVariable String rest) {
    return rest;
  }

  @ExceptionHandler(IllegalStateException.class)
  @ResponseStatus(HttpStatus.CONFLICT)
  public Problem conflict(IllegalStateException e) {
    return new Problem(e.getMessage());
  }

  public record PageOf<T>(List<T> items, long total) {}

  public record Filter(String text, Integer minYear) {}

  public record Label(String name, String caption) {}

  public record Problem(String message) {}
}
