package test.vineyard.partners;

import org.springframework.security.access.prepost.PreAuthorize;
import org.springframework.web.bind.annotation.RestController;

@RestController
public class PartnerController implements PartnerApi {
  @Override
  public Offer offer(long offerId) {
    return new Offer(offerId, 0.1);
  }

  @Override
  @PreAuthorize("isAuthenticated()")
  public void accept(long offerId) {}
}
