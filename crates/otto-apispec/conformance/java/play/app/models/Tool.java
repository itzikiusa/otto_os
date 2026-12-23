package models;

import com.fasterxml.jackson.annotation.JsonProperty;
import java.util.List;

public record Tool(long id, String name, @JsonProperty("shelf_no") int shelf, List<Part> parts) {
  public record Part(String kind, boolean sharp) {}
}
