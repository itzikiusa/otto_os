package test.skydive.jumps;

import com.fasterxml.jackson.annotation.JsonProperty;
import jakarta.validation.constraints.Min;
import jakarta.validation.constraints.NotBlank;
import java.util.List;

public record Jump(long id, @NotBlank String jumper, @Min(1000) int altitude, @JsonProperty("exit_order") List<String> exitOrder, Kind kind) {
  public enum Kind { SOLO, TANDEM }
}
