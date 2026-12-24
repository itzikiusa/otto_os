package test.reading;

import com.fasterxml.jackson.annotation.JsonProperty;
import java.util.List;

public record Reader(long id, String name, @JsonProperty("card_no") int card, List<Loan> loans) {
  public record Loan(String title, boolean late) {}
}
