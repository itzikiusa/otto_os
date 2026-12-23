package test.vineyard.bottles;

import java.math.BigDecimal;
import java.time.LocalDate;
import java.util.List;
import java.util.Map;
import java.util.UUID;

import com.fasterxml.jackson.annotation.JsonIgnore;
import com.fasterxml.jackson.annotation.JsonProperty;

import jakarta.validation.constraints.Max;
import jakarta.validation.constraints.Min;
import jakarta.validation.constraints.NotBlank;
import jakarta.validation.constraints.NotNull;
import jakarta.validation.constraints.Size;

/** One bottle in the cellar. */
public class Bottle {
  private UUID id;
  @NotBlank @Size(max = 80) private String name;
  @NotNull private Grape grape;
  @Min(1900) @Max(2100) private int year;
  private BigDecimal price;
  private LocalDate bottledOn;
  private List<String> notes;
  private Map<String, Integer> scores;
  @JsonProperty("cellar_row") private String cellarRow;
  @JsonIgnore private String secret;

  public UUID getId() { return id; }
  public void setId(UUID id) { this.id = id; }
  public String getName() { return name; }
  public void setName(String name) { this.name = name; }
  public Grape getGrape() { return grape; }
  public void setGrape(Grape grape) { this.grape = grape; }
  public int getYear() { return year; }
  public void setYear(int year) { this.year = year; }
  public BigDecimal getPrice() { return price; }
  public void setPrice(BigDecimal price) { this.price = price; }
  public LocalDate getBottledOn() { return bottledOn; }
  public void setBottledOn(LocalDate bottledOn) { this.bottledOn = bottledOn; }
  public List<String> getNotes() { return notes; }
  public void setNotes(List<String> notes) { this.notes = notes; }
  public Map<String, Integer> getScores() { return scores; }
  public void setScores(Map<String, Integer> scores) { this.scores = scores; }
  public String getCellarRow() { return cellarRow; }
  public void setCellarRow(String cellarRow) { this.cellarRow = cellarRow; }
  public String getSecret() { return secret; }
  public void setSecret(String secret) { this.secret = secret; }

  public enum Grape { MERLOT, SYRAH, RIESLING }
}
