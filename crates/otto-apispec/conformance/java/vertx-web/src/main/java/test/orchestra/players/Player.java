package test.orchestra.players;

import com.fasterxml.jackson.annotation.JsonProperty;
import java.util.List;

public record Player(int id, String name, @JsonProperty("chair_no") int chair, List<String> instruments) {}
