package test.laundry.loads;

import com.fasterxml.jackson.annotation.JsonProperty;
import java.util.List;

public record Load(long id, String owner, double kilos, @JsonProperty("delicate_wash") boolean delicate, List<Item> items) {
  public record Item(String kind, int count) {}
}
