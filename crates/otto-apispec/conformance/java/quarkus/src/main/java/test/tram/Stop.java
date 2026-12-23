package test.tram;

import com.fasterxml.jackson.annotation.JsonIgnore;
import com.fasterxml.jackson.annotation.JsonProperty;
import jakarta.validation.constraints.NotNull;
import java.util.List;

public class Stop {
  public long id;
  @NotNull public String name;
  @JsonProperty("wheel_chair") public boolean wheelChair;
  public List<String> lines = List.of();
  public Zone zone = Zone.CITY;
  @JsonIgnore public String secret;

  public enum Zone { CITY, COAST }
}
