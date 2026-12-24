package test.apiary;

import com.fasterxml.jackson.annotation.JsonProperty;
import io.micronaut.core.annotation.Nullable;
import io.micronaut.serde.annotation.Serdeable;
import java.util.List;

@Serdeable
public record Hive(long id, String name, @JsonProperty("frame_count") int frames, @Nullable Double kilos, List<Queen> queens) {
  @Serdeable
  public record Queen(String colour, boolean marked) {}
}
