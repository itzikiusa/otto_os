package test.vineyard.admin;

import org.springframework.web.bind.annotation.RequestMapping;
import org.springframework.web.bind.annotation.RestController;

@RestController
@RequestMapping("/admin/keepers")
public class KeeperController extends CrudController<KeeperController.Keeper, Long> {
  public record Keeper(Long id, String name) {}
}
