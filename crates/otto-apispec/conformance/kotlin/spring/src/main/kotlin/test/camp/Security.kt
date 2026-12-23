package test.camp

import org.springframework.context.annotation.Bean
import org.springframework.context.annotation.Configuration
import org.springframework.http.HttpMethod
import org.springframework.security.config.annotation.web.builders.HttpSecurity
import org.springframework.security.config.annotation.web.invoke
import org.springframework.security.core.userdetails.User
import org.springframework.security.provisioning.InMemoryUserDetailsManager
import org.springframework.security.web.SecurityFilterChain

@Configuration
class Security {
    @Bean
    fun chain(http: HttpSecurity): SecurityFilterChain {
        http {
            csrf { disable() }
            httpBasic { }
            authorizeHttpRequests {
                authorize(HttpMethod.DELETE, "/v1/pitches/**", authenticated)
                authorize("/staff/**", authenticated)
                authorize(anyRequest, permitAll)
            }
        }
        return http.build()
    }

    @Bean
    fun users() = InMemoryUserDetailsManager(User.withUsername("boss").password("{noop}letmein").build())
}
