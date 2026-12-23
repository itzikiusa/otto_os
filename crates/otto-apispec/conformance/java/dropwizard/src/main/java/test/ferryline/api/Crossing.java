package test.ferryline.api;

import com.fasterxml.jackson.annotation.JsonProperty;
import jakarta.validation.constraints.Min;
import jakarta.validation.constraints.NotEmpty;
import java.util.List;

public class Crossing {
  @JsonProperty private long id;
  @JsonProperty @NotEmpty private String ship;
  @JsonProperty("car_places") @Min(0) private int carPlaces;
  @JsonProperty private List<Stop> stops;

  private Crossing() {} // for Jackson

  public Crossing(long id, String ship, int carPlaces, List<Stop> stops) {
    this.id = id;
    this.ship = ship;
    this.carPlaces = carPlaces;
    this.stops = stops;
  }

  public record Stop(String harbour, double hours) {}
}
