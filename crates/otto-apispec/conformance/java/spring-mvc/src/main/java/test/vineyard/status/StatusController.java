package test.vineyard.status;

import java.util.Map;

import org.springframework.http.ResponseEntity;
import org.springframework.stereotype.Controller;
import org.springframework.ui.Model;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.PostMapping;
import org.springframework.web.bind.annotation.RequestMapping;
import org.springframework.web.bind.annotation.RequestMethod;
import org.springframework.web.bind.annotation.ResponseBody;

@Controller
public class StatusController {
  @GetMapping({"/status", "/health"})
  @ResponseBody
  public Map<String, String> status() {
    return Map.of("state", "up");
  }

  @RequestMapping("/echo")
  public ResponseEntity<Void> echo() {
    return ResponseEntity.ok().build();
  }

  @RequestMapping(path = "/probe", method = {RequestMethod.HEAD, RequestMethod.OPTIONS})
  public ResponseEntity<Void> probe() {
    return ResponseEntity.noContent().build();
  }

  @RequestMapping(value = "/trace", method = RequestMethod.TRACE)
  @ResponseBody
  public String trace() {
    return "";
  }

  @GetMapping("/legacy")
  public String legacy(Model model) {
    return "redirect:/status";
  }

  @GetMapping("${vineyard.export.path}/daily")
  @ResponseBody
  public String export() {
    return "";
  }

  @PostMapping("${APP_HOOK_PATH}")
  public ResponseEntity<Void> hook() {
    return ResponseEntity.noContent().build();
  }
}
