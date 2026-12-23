package test.vineyard.admin;

import java.util.List;

import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.PathVariable;
import org.springframework.web.bind.annotation.PostMapping;
import org.springframework.web.bind.annotation.RequestBody;

public abstract class CrudController<T, K> {
  @GetMapping
  public List<T> all() {
    return List.of();
  }

  @GetMapping("/{key}")
  public T byKey(@PathVariable K key) {
    return null;
  }

  @PostMapping
  public T add(@RequestBody T item) {
    return item;
  }
}
