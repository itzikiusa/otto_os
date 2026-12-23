package test.ferryline;

import java.security.Principal;

public record Captain(String name) implements Principal {
  @Override
  public String getName() {
    return name;
  }
}
