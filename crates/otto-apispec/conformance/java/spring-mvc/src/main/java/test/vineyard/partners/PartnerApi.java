package test.vineyard.partners;

import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.PathVariable;
import org.springframework.web.bind.annotation.PostMapping;
import org.springframework.web.bind.annotation.RequestMapping;

/** The mapping lives on the interface; the controller only implements it. */
@RequestMapping("/offers")
public interface PartnerApi {
  @GetMapping("/{offerId}")
  Offer offer(@PathVariable("offerId") long offerId);

  @PostMapping("/{offerId}/accept")
  void accept(@PathVariable("offerId") long offerId);

  record Offer(long id, double discount) {}
}
