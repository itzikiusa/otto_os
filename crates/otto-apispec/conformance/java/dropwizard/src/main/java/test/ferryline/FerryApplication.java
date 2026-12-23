package test.ferryline;

import io.dropwizard.assets.AssetsBundle;
import io.dropwizard.auth.AuthDynamicFeature;
import io.dropwizard.auth.AuthValueFactoryProvider;
import io.dropwizard.auth.basic.BasicCredentialAuthFilter;
import io.dropwizard.core.Application;
import io.dropwizard.core.Configuration;
import io.dropwizard.core.setup.Bootstrap;
import io.dropwizard.core.setup.Environment;
import io.dropwizard.forms.MultiPartBundle;
import java.util.Optional;
import test.ferryline.resources.CrossingResource;
import test.ferryline.resources.HarbourResource;

public class FerryApplication extends Application<Configuration> {
  public static void main(String[] args) throws Exception {
    new FerryApplication().run(args);
  }

  @Override
  public void initialize(Bootstrap<Configuration> bootstrap) {
    bootstrap.addBundle(new AssetsBundle("/assets", "/static"));
    bootstrap.addBundle(new MultiPartBundle());
  }

  @Override
  public void run(Configuration configuration, Environment environment) {
    environment.jersey().register(new AuthDynamicFeature(new BasicCredentialAuthFilter.Builder<Captain>()
        .setAuthenticator(c -> "letmein".equals(c.getPassword()) ? Optional.of(new Captain(c.getUsername())) : Optional.empty())
        .setRealm("bridge")
        .buildAuthFilter()));
    environment.jersey().register(new AuthValueFactoryProvider.Binder<>(Captain.class));
    environment.jersey().register(new CrossingResource());
    environment.jersey().register(HarbourResource.class);
  }
}
