package test.skydive;

import org.springframework.http.server.reactive.ServerHttpRequest;
import org.springframework.stereotype.Controller;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.PostMapping;
import org.springframework.web.bind.annotation.RequestMapping;
import org.springframework.web.bind.annotation.RequestMethod;
import org.springframework.web.bind.annotation.ResponseBody;

@Controller
public class PageController {
  @RequestMapping("/echo")
  @ResponseBody
  public String echo(ServerHttpRequest request) {
    return request.getMethod().name();
  }

  @RequestMapping(value = "/probe", method = {RequestMethod.HEAD, RequestMethod.OPTIONS})
  @ResponseBody
  public String probe() {
    return "";
  }

  @GetMapping("${skydive.feed}/news")
  @ResponseBody
  public String news() {
    return "news";
  }

  @GetMapping("/files/{*rest}")
  @ResponseBody
  public String files(@org.springframework.web.bind.annotation.PathVariable String rest) {
    return rest;
  }

  @GetMapping("/seasons/{year:[0-9]{4}}")
  @ResponseBody
  public String season(@org.springframework.web.bind.annotation.PathVariable int year) {
    return "" + year;
  }

  @PostMapping("${APP_HOOK_PATH}")
  @ResponseBody
  public String hook() {
    return "";
  }
}
