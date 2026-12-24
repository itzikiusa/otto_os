package test.garden

import io.micronaut.http.HttpRequest
import io.micronaut.security.authentication.Authentication
import io.micronaut.security.filters.AuthenticationFetcher
import jakarta.inject.Singleton
import org.reactivestreams.Publisher
import reactor.core.publisher.Mono

@Singleton
class TokenReader : AuthenticationFetcher<HttpRequest<*>> {
    override fun fetchAuthentication(request: HttpRequest<*>): Publisher<Authentication> =
        if (request.headers.authorization.orElse("") == "Bearer letmein") Mono.just(Authentication.build("gardener")) else Mono.empty()
}
