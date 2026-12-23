package test.reef.model;

import java.time.LocalDate;
import java.util.List;

public class Coral {
  private long id;
  private String species;
  private Double depth;
  private List<Sighting> sightings = List.of();

  public Coral() {}

  public Coral(long id, String species, Double depth, List<Sighting> sightings) {
    this.id = id;
    this.species = species;
    this.depth = depth;
    this.sightings = sightings;
  }

  public long getId() { return id; }
  public void setId(long id) { this.id = id; }
  public String getSpecies() { return species; }
  public void setSpecies(String species) { this.species = species; }
  public Double getDepth() { return depth; }
  public void setDepth(Double depth) { this.depth = depth; }
  public List<Sighting> getSightings() { return sightings; }
  public void setSightings(List<Sighting> sightings) { this.sightings = sightings; }

  public record Sighting(String diver, int count) {}
}
