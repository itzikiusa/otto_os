package test.vineyard.config;

import static org.springframework.web.servlet.function.RequestPredicates.accept;
import static org.springframework.web.servlet.function.RouterFunctions.route;

import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;
import org.springframework.http.MediaType;
import org.springframework.web.servlet.config.annotation.ApiVersionConfigurer;
import org.springframework.web.servlet.config.annotation.PathMatchConfigurer;
import org.springframework.web.servlet.config.annotation.ResourceHandlerRegistry;
import org.springframework.web.servlet.config.annotation.ViewControllerRegistry;
import org.springframework.web.servlet.config.annotation.WebMvcConfigurer;
import org.springframework.web.servlet.function.RouterFunction;
import org.springframework.web.servlet.function.ServerResponse;

import test.vineyard.partners.PartnerController;

@Configuration
public class WebConfig implements WebMvcConfigurer {
  @Override
  public void configurePathMatch(PathMatchConfigurer configurer) {
    configurer.addPathPrefix("/partners", type -> type.getPackageName().startsWith(PartnerController.class.getPackageName()));
  }

  @Override
  public void configureApiVersioning(ApiVersionConfigurer configurer) {
    configurer.useRequestHeader("Api-Version").setDefaultVersion("1");
  }

  @Override
  public void addViewControllers(ViewControllerRegistry registry) {
    registry.addRedirectViewController("/home", "/status");
  }

  @Override
  public void addResourceHandlers(ResourceHandlerRegistry registry) {
    registry.addResourceHandler("/labels/**").addResourceLocations("classpath:/labels/");
  }

  @Bean
  RouterFunction<ServerResponse> pressRoutes(PressHandler press) {
    return route()
        .path("/press", builder -> builder
            .GET("", accept(MediaType.APPLICATION_JSON), press::all)
            .GET("/{pressId}", press::one)
            .nest(accept(MediaType.APPLICATION_JSON), inner -> inner.POST("/{pressId}/runs", press::run)))
        .DELETE("/press/{pressId}", press::remove)
        .build();
  }
}
