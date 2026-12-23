package test.reef;

import java.net.URI;
import org.glassfish.jersey.grizzly2.httpserver.GrizzlyHttpServerFactory;

public final class Main {
  public static void main(String[] args) {
    GrizzlyHttpServerFactory.createHttpServer(URI.create("http://127.0.0.1:8099/"), new ReefApplication());
  }
}
