//! One small invented program per framework.

use super::items::add_file;
use super::read_program;
use super::userver::configs;
use crate::langs::tokens::check::{answer, fields, mime, needs, op, params, routes, statuses};
use crate::langs::tokens::syn::Program;
use crate::langs::Found;
use crate::model::{Auth, Op, Request, Scheme};

fn read(files: &[(&str, &str)]) -> Found {
    let mut p = Program::default();
    let mut yaml: Vec<&str> = Vec::new();
    for (rel, text) in files {
        if rel.contains(".yaml") {
            yaml.push(rel);
        } else {
            add_file(&mut p, rel, text);
        }
    }
    let text = |rel: &str| files.iter().find(|f| f.0 == rel).map(|f| f.1.to_owned());
    read_program(&p, &configs(&yaml, &text))
}

#[test]
fn crow() {
    let found = read(&[
        (
            "src/main.cpp",
            r#"
#include <crow.h>
#include "books.h"
struct Guard : crow::ILocalMiddleware {
  struct context {};
  void before_handle(crow::request& req, crow::response& res, context& ctx) {
    if (req.get_header_value("Authorization").substr(0, 7) != "Bearer ") { res.code = 401; res.end(); }
  }
  void after_handle(crow::request&, crow::response&, context&) {}
};
int main() {
  crow::App<Guard> app;
  CROW_ROUTE(app, "/")([] { return "hello"; });
  CROW_ROUTE(app, "/sum/<int>/<int>")([](int left, int right) {
    crow::json::wvalue out;
    out["total"] = left + right;
    return out;
  });
  CROW_ROUTE(app, "/items").methods("POST"_method, crow::HTTPMethod::Put).CROW_MIDDLEWARES(app, Guard)
  ([](const crow::request& req) {
    auto body = crow::json::load(req.body);
    if (!body) return crow::response(400);
    std::string title = body["title"].s();
    return crow::response(crow::status::CREATED, title);
  });
  CROW_ROUTE(app, "/search")([](const crow::request& req) {
    auto page = req.url_params.get("page");
    return crow::response(200);
  });
  CROW_WEBSOCKET_ROUTE(app, "/live").onmessage([&](crow::websocket::connection& c, const std::string& d, bool b) {});
  auto bp = books();
  app.register_blueprint(bp);
  app.port(18080).run();
}
"#,
        ),
        (
            "src/books.h",
            r#"
inline crow::Blueprint books() {
  crow::Blueprint bp("books");
  CROW_BP_ROUTE(bp, "/<string>").methods(crow::HTTPMethod::Delete)([](std::string isbn) { return crow::response(204); });
  return bp;
}
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /books/{isbn}",
            "GET /",
            "GET /live",
            "GET /search",
            "GET /sum/{left}/{right}",
            "POST /items",
            "PUT /items",
        ]
    );
    let items = op(&found, "POST", "/items");
    assert_eq!(fields(&found, items), ["title"]);
    assert_eq!(statuses(items), [201, 400]);
    assert!(needs(items, &Scheme::Bearer));
    let sum = op(&found, "GET", "/sum/{left}/{right}");
    assert_eq!(sum.params[0].schema["type"], "integer");
    assert_eq!(answer(&found, sum, 200), ["total"]);
    assert!(matches!(sum.auth, Auth::None));
    assert_eq!(params(op(&found, "GET", "/search")), ["query:page?"]);
}

#[test]
fn drogon() {
    let found = read(&[
        (
            "controllers/Users.h",
            r#"
#pragma once
#include <drogon/HttpController.h>
using namespace drogon;
namespace api::v1 {
class Users : public drogon::HttpController<Users> {
 public:
  METHOD_LIST_BEGIN
  METHOD_ADD(Users::login, "/token?userId={1}&passwd={2}", Post);
  METHOD_ADD(Users::info, "/{1}/info", Get, "LoginFilter");
  ADD_METHOD_TO(Users::info, "/people/{userId}", Get);
  METHOD_LIST_END
  void login(const HttpRequestPtr &req, std::function<void(const HttpResponsePtr &)> &&callback,
             std::string &&userId, const std::string &passwd);
  void info(const HttpRequestPtr &req, std::function<void(const HttpResponsePtr &)> &&callback,
            int userId) const;
};
}
"#,
        ),
        (
            "controllers/Users.cc",
            r#"
#include "Users.h"
void api::v1::Users::login(const HttpRequestPtr &req, std::function<void(const HttpResponsePtr &)> &&callback,
                   std::string &&userId, const std::string &passwd) {
  Json::Value ret;
  ret["token"] = "abc";
  auto resp = HttpResponse::newHttpJsonResponse(ret);
  callback(resp);
}
void api::v1::Users::info(const HttpRequestPtr &req, std::function<void(const HttpResponsePtr &)> &&callback,
                  int userId) const {
  auto resp = HttpResponse::newHttpResponse();
  resp->setStatusCode(k404NotFound);
  callback(resp);
}
"#,
        ),
        (
            "main.cc",
            r#"
#include <drogon/drogon.h>
int main() {
  drogon::app().registerHandler("/echo?name={1}",
    [](const HttpRequestPtr &req, std::function<void(const HttpResponsePtr &)> &&callback, const std::string &name) {
      auto json = req->getJsonObject();
      auto text = (*json)["text"].asString();
      callback(HttpResponse::newHttpResponse());
    }, {Get, Post});
  drogon::app().run();
}
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "GET /api/v1/Users/{userId}/info",
            "GET /echo",
            "GET /people/{userId}",
            "POST /api/v1/Users/token",
            "POST /echo",
        ]
    );
    let login = op(&found, "POST", "/api/v1/Users/token");
    assert_eq!(params(login), ["query:passwd?", "query:userId?"]);
    assert_eq!(answer(&found, login, 200), ["token"]);
    let info = op(&found, "GET", "/api/v1/Users/{userId}/info");
    assert_eq!(info.params[0].schema["type"], "integer");
    assert_eq!(statuses(info), [404]);
    // The filter is not part of the program.
    assert!(matches!(info.auth, Auth::Unknown));
    let echo = op(&found, "POST", "/echo");
    assert_eq!(fields(&found, echo), ["text"]);
}

#[test]
fn oatpp() {
    let found = read(&[
        (
            "src/UserController.hpp",
            r#"
#include OATPP_CODEGEN_BEGIN(DTO)
class UserDto : public oatpp::DTO {
  DTO_INIT(UserDto, DTO)
  DTO_FIELD(Int32, id);
  DTO_FIELD(String, name, "user-name");
};
#include OATPP_CODEGEN_END(DTO)
#include OATPP_CODEGEN_BEGIN(ApiController)
class UserController : public oatpp::web::server::api::ApiController {
public:
  UserController(const std::shared_ptr<ObjectMapper>& mapper) : oatpp::web::server::api::ApiController(mapper) {}
  ENDPOINT_INFO(createUser) {
    info->summary = "Create a user";
    info->addConsumes<Object<UserDto>>("application/json");
    info->addResponse<Object<UserDto>>(Status::CODE_201, "application/json");
  }
  ENDPOINT("POST", "users", createUser, BODY_DTO(Object<UserDto>, user)) {
    OATPP_ASSERT_HTTP(user->name, Status::CODE_400, "no name");
    return createDtoResponse(Status::CODE_201, user);
  }
  ENDPOINT("GET", "users/{userId}", getUser, PATH(Int32, userId), QUERY(String, lang, "language", "en"),
           HEADER(String, trace, "X-Trace")) {
    return createResponse(Status::CODE_204, "");
  }
};
#include OATPP_CODEGEN_END(ApiController)
"#,
        ),
        (
            "src/App.cpp",
            r#"
void run() {
  auto router = oatpp::web::server::HttpRouter::createShared();
  router->addController(std::make_shared<UserController>(mapper));
}
"#,
        ),
    ]);
    assert_eq!(routes(&found), ["GET /users/{userId}", "POST /users"]);
    let create = op(&found, "POST", "/users");
    assert_eq!(create.summary.as_deref(), Some("Create a user"));
    assert_eq!(fields(&found, create), ["id", "user-name"]);
    assert_eq!(statuses(create), [201, 400]);
    let get = op(&found, "GET", "/users/{userId}");
    assert_eq!(
        params(get),
        ["header:X-Trace", "path:userId", "query:language?"]
    );
}

#[test]
fn pistache() {
    let found = read(&[(
        "main.cc",
        r#"
#include <pistache/router.h>
using namespace Pistache;
class Stats {
 public:
  void setup() {
    using namespace Rest;
    Routes::Get(router, "/value/:name", Routes::bind(&Stats::get, this));
    Routes::Post(router, "/record/:name/:value?", Routes::bind(&Stats::record, this));
  }
 private:
  void get(const Rest::Request& request, Http::ResponseWriter response) {
    auto name = request.param(":name").as<std::string>();
    auto deep = request.query().get("deep");
    if (name.empty()) { response.send(Http::Code::Not_Found, "missing"); return; }
    response.send(Http::Code::Ok, name, MIME(Text, Plain));
  }
  void record(const Rest::Request& request, Http::ResponseWriter response) {
    response.send(Http::Code::Created);
  }
  Rest::Router router;
};
"#,
    )]);
    let all = routes(&found);
    assert!(all.contains(&"GET /value/{name}".to_owned()), "{all:?}");
    assert!(
        all.iter().any(|r| r.starts_with("POST /record/{name}")),
        "{all:?}"
    );
    let get = op(&found, "GET", "/value/{name}");
    assert_eq!(params(get), ["path:name", "query:deep?"]);
    assert_eq!(statuses(get), [200, 404]);
}

#[test]
fn httplib() {
    let found = read(&[(
        "server.cpp",
        r#"
#include "httplib.h"
void routes(httplib::Server& svr) {
  svr.Get(R"(/numbers/(\d+))", [](const httplib::Request& req, httplib::Response& res) {
    auto n = req.matches[1];
    res.set_content(n, "text/plain");
  });
  svr.Post("/users/:id", [](const httplib::Request& req, httplib::Response& res) {
    auto id = req.path_params.at("id");
    auto j = nlohmann::json::parse(req.body);
    std::string name = j.at("name").get<std::string>();
    nlohmann::json out = {{"id", id}, {"ok", true}};
    res.status = 201;
    res.set_content(out.dump(), "application/json");
  });
}
int main() {
  httplib::Server svr;
  routes(svr);
  svr.set_mount_point("/public", "./www");
  httplib::Client cli("localhost", 8080);
  cli.Get("/not-a-route");
  svr.listen("0.0.0.0", 8080);
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        ["GET /numbers/{param1}", "GET /public/*", "POST /users/{id}"]
    );
    let create = op(&found, "POST", "/users/{id}");
    assert_eq!(fields(&found, create), ["name"]);
    assert_eq!(answer(&found, create, 201), ["id", "ok"]);
}

#[test]
fn restinio() {
    let found = read(&[(
        "main.cpp",
        r#"
#include <restinio/all.hpp>
using router_t = restinio::router::express_router_t<>;
auto make() {
  auto router = std::make_unique<router_t>();
  router->http_get("/books/:id(\\d+)", [](auto req, auto params) {
    const auto qp = restinio::parse_query(req->header().query());
    auto full = qp["full"];
    return req->create_response(restinio::status_ok())
      .append_header(restinio::http_field::content_type, "application/json")
      .set_body("{\"id\": 1}").done();
  });
  router->add_handler(restinio::http_method_patch(), "/books/:id", [](auto req, auto params) {
    return req->create_response(restinio::status_no_content()).done();
  });
  return router;
}
"#,
    )]);
    assert_eq!(routes(&found), ["GET /books/{id}", "PATCH /books/{id}"]);
    let get = op(&found, "GET", "/books/{id}");
    assert_eq!(params(get), ["path:id", "query:full?"]);
    assert_eq!(answer(&found, get, 200), ["id"]);
    assert_eq!(statuses(op(&found, "PATCH", "/books/{id}")), [204]);
}

#[test]
fn cpprestsdk() {
    let found = read(&[(
        "main.cpp",
        r#"
#include <cpprest/http_listener.h>
using namespace web::http;
using namespace web::http::experimental::listener;
void on_get(http_request request) {
  web::json::value answer;
  answer[U("count")] = web::json::value::number(3);
  request.reply(status_codes::OK, answer);
}
void on_post(http_request request) {
  auto body = request.extract_json().get();
  auto name = body[U("name")].as_string();
  request.reply(status_codes::Created);
}
int main() {
  http_listener listener(U("http://localhost:8080/api/orders"));
  listener.support(methods::GET, on_get);
  listener.support(methods::POST, on_post);
  listener.open().wait();
}
"#,
    )]);
    assert_eq!(routes(&found), ["GET /api/orders", "POST /api/orders"]);
    let post = op(&found, "POST", "/api/orders");
    assert_eq!(fields(&found, post), ["name"]);
    assert_eq!(statuses(post), [201]);
    assert_eq!(
        answer(&found, op(&found, "GET", "/api/orders"), 200),
        ["count"]
    );
}

#[test]
fn poco() {
    let found = read(&[(
        "main.cpp",
        r#"
#include <Poco/Net/HTTPServer.h>
class HelloHandler : public Poco::Net::HTTPRequestHandler {
 public:
  void handleRequest(HTTPServerRequest& request, HTTPServerResponse& response) override {
    response.setStatus(HTTPResponse::HTTP_OK);
    response.setContentType("text/html");
    response.send() << "hi";
  }
};
class Factory : public HTTPRequestHandlerFactory {
 public:
  HTTPRequestHandler* createRequestHandler(const HTTPServerRequest& request) override {
    if (request.getURI() == "/hello" && request.getMethod() == HTTPRequest::HTTP_GET) return new HelloHandler;
    if (request.getURI().find("/files/") == 0) return new HelloHandler();
    return nullptr;
  }
};
"#,
    )]);
    assert_eq!(routes(&found), ["GET /hello"]);
    let hello = op(&found, "GET", "/hello");
    assert_eq!(statuses(hello), [200]);
    assert_eq!(hello.replies[0].mime.as_deref(), Some("text/html"));
    assert!(found.needs_look.iter().any(|l| l.text.contains("/files/")));
}

#[test]
fn userver() {
    let found = read(&[
        (
            "configs/static_config.yaml",
            r#"
components_manager:
  components:
    handler-greeting:
      path: /greet/{name}
      method: GET,POST
      task_processor: main
      auth:
        types: [bearer]
    handler-ping:
      path: /ping
      method: GET
"#,
        ),
        (
            "src/hello.cpp",
            r#"
class Greeting final : public server::handlers::HttpHandlerBase {
 public:
  static constexpr std::string_view kName = "handler-greeting";
  std::string HandleRequestThrow(const server::http::HttpRequest& request, server::request::RequestContext&) const override {
    const auto& name = request.GetPathArg("name");
    if (request.GetArg("lang").empty()) {
      throw server::handlers::ResourceNotFound();
    }
    request.GetHttpResponse().SetContentType(http::content_type::kApplicationJson);
    return "hello";
  }
};
class Forgotten final : public server::handlers::HttpHandlerBase {
 public:
  static constexpr std::string_view kName = "handler-forgotten";
  std::string HandleRequestThrow(const server::http::HttpRequest& request, server::request::RequestContext&) const override { return ""; }
};
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        ["GET /greet/{name}", "GET /ping", "POST /greet/{name}"]
    );
    let greet = op(&found, "GET", "/greet/{name}");
    assert_eq!(greet.file, "configs/static_config.yaml");
    assert_eq!(params(greet), ["path:name", "query:lang?"]);
    assert_eq!(statuses(greet), [200, 404]);
    assert!(needs(greet, &Scheme::Bearer));
    assert!(found.needs_look.iter().any(|l| l.text == "Forgotten"));
}

#[test]
fn userver_lists_values_and_forms() {
    let found = read(&[
        (
            "etc/service.yaml",
            r#"config_vars: /etc/bakery/vars.yaml
components_manager:
  components:
    handler-static:
      path: /pictures/*
      method: GET
    handler-oven:
      path: $oven-path
      method: GET,POST,DELETE
    handler-first:
      path: /first
      method: GET
    handler-second:
      path: /second
      method: GET
    handler-order:
      path: /orders
      method: POST
      parse_args_from_body: true
    handler-label:
      path: /labels
      method: POST
    handler-late:
      path: $late-path
      path#env: LATE_PATH
      method: POST
    handler-gone:
      load-enabled: $with-gone
      path: /gone
      method: GET
"#,
        ),
        ("etc/vars.yaml", "oven-path: /ovens\nwith-gone: false\n"),
        (
            "src/main.cpp",
            r#"
struct Bun { int id{}; std::string name; };
class Oven final : public server::handlers::HttpHandlerJsonBase {
 public:
  static constexpr std::string_view kName = "handler-oven";
  Value HandleRequestJsonThrow(const HttpRequest& request, const Value& body, RequestContext&) const override {
    if (request.GetMethod() == server::http::HttpMethod::kPost) {
      request.SetResponseStatus(server::http::HttpStatus::kCreated);
      return formats::json::ValueBuilder{body.As<Bun>()}.ExtractValue();
    }
    if (request.GetMethod() == server::http::HttpMethod::kDelete) return {};
    formats::json::ValueBuilder all{formats::json::Type::kArray};
    all.PushBack(Bun{1, "rye"});
    return all.ExtractValue();
  }
};
class Quiet final : public server::handlers::HttpHandlerBase {
 public:
  std::string HandleRequestThrow(const server::http::HttpRequest& request, server::request::RequestContext&) const override {
    request.SetResponseStatus(server::http::HttpStatus::kNoContent);
    return {};
  }
};
class Order final : public server::handlers::HttpHandlerBase {
 public:
  static constexpr std::string_view kName = "handler-order";
  std::string HandleRequestThrow(const server::http::HttpRequest& request, server::request::RequestContext&) const override {
    return request.GetArg("buyer");
  }
};
class Label final : public server::handlers::HttpHandlerBase {
 public:
  static constexpr std::string_view kName = "handler-label";
  std::string HandleRequestThrow(const server::http::HttpRequest& request, server::request::RequestContext&) const override {
    const auto& paper = request.GetFormDataArg("paper");
    auto words = std::string{request.GetFormDataArg("words").value};
    return words + std::to_string(paper.value.size());
  }
};
int main(int argc, char* argv[]) {
  const auto list = components::MinimalServerComponentList()
      .Append<server::handlers::HttpHandlerStatic>()
      .Append<Oven>().Append<Order>().Append<Label>()
      .Append<Quiet>("handler-first").Append<Quiet>("handler-second").Append<Quiet>("handler-late").Append<Quiet>("handler-gone");
  return utils::DaemonMain(argc, argv, list);
}
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "DELETE /ovens",
            "GET /first",
            "GET /ovens",
            "GET /pictures/*",
            "GET /second",
            "POST /labels",
            "POST /orders",
            "POST /ovens",
        ]
    );
    assert_eq!(statuses(op(&found, "GET", "/second")), [204]);
    assert_eq!(statuses(op(&found, "GET", "/pictures/*")), [200, 404]);
    let add = op(&found, "POST", "/ovens");
    assert_eq!(statuses(add), [201]);
    assert_eq!(answer(&found, add, 201), ["id", "name"]);
    let all = op(&found, "GET", "/ovens");
    assert_eq!(all.replies[0].schema.as_ref().unwrap()["type"], "array");
    let none = op(&found, "DELETE", "/ovens");
    assert_eq!(none.replies[0].schema.as_ref().unwrap()["nullable"], true);
    let order = op(&found, "POST", "/orders");
    assert_eq!(mime(order), "application/x-www-form-urlencoded");
    assert_eq!(fields(&found, order), ["buyer"]);
    assert_eq!(
        order.replies[0].mime.as_deref(),
        Some("application/octet-stream")
    );
    let Request::Bodies { bodies, .. } = &op(&found, "POST", "/labels").request else {
        panic!("no form");
    };
    assert_eq!(bodies[0].schema["properties"]["paper"]["format"], "binary");
    assert!(bodies[0].schema["properties"]["words"]
        .get("format")
        .is_none());
    let [late] = &found.needs_look[..] else {
        panic!("{:?}", found.needs_look);
    };
    assert_eq!(late.line, 25);
}

#[test]
fn lithium() {
    let found = read(&[(
        "main.cc",
        r#"
#include <lithium_http_server.hh>
using namespace li;
int main() {
  http_api api;
  http_api admin;
  admin.get("/stats") = [&](http_request& request, http_response& response) {
    response.write_json(s::hits = 3);
  };
  api.get("/hello/{{name}}") = [&](http_request& request, http_response& response) {
    auto p = request.url_parameters(s::name = std::string());
    auto q = request.get_parameters(s::page = std::optional<int>());
    response.write("hello");
  };
  api.post("/orders") = [&](http_request& request, http_response& response) {
    auto o = request.post_parameters(s::amount = int());
    throw http_error::unauthorized("no");
  };
  api.add_subapi("/admin", admin);
  http_serve(api, 12345);
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        ["GET /admin/stats", "GET /hello/{name}", "POST /orders"]
    );
    assert_eq!(
        params(op(&found, "GET", "/hello/{name}")),
        ["path:name", "query:page?"]
    );
    let orders = op(&found, "POST", "/orders");
    assert_eq!(mime(orders), "application/x-www-form-urlencoded");
    assert_eq!(fields(&found, orders), ["amount"]);
    assert!(statuses(orders).contains(&401));
    assert_eq!(
        answer(&found, op(&found, "GET", "/admin/stats"), 200),
        ["hits"]
    );
}

#[test]
fn frameworks_nobody_listed() {
    let found = read(&[(
        "main.cpp",
        r#"
void listing(Req* req, Res* res) {}
int main() {
  Server server;
  server.get("/things/:id", listing);
  server.on("/things", HTTP_POST, [](AsyncWebServerRequest *request) { request->send(200); });
}
"#,
    )]);
    assert_eq!(routes(&found), ["GET /things/{id}", "POST /things"]);
    assert!(found.ops.iter().all(|o| o.framework == "generic"));
    assert!(!matches!(found.ops[0].request, Request::Bodies { .. }));
}

#[test]
fn paths_only_known_at_run_time() {
    let found = read(&[(
        "main.cpp",
        r#"
#include "httplib.h"
int main(int argc, char** argv) {
  httplib::Server svr;
  svr.Get(argv[1], [](const httplib::Request& req, httplib::Response& res) {});
}
"#,
    )]);
    assert!(found.ops.is_empty());
    assert_eq!(found.needs_look.len(), 1);
    assert_eq!(found.needs_look[0].line, 5);
}

/// Where there is something to look at, as `line text`.
fn looks(found: &Found) -> Vec<String> {
    found
        .needs_look
        .iter()
        .map(|l| format!("{} {}", l.line, l.text))
        .collect()
}

fn shown(op: &Op, status: i64) -> String {
    let reply = op.replies.iter().find(|r| r.status == Some(status));
    let reply = reply.unwrap_or_else(|| panic!("no {status}: {:?}", op.replies));
    let schema = reply
        .schema
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    format!("{} {schema}", reply.mime.as_deref().unwrap_or("-"))
}

fn sent(op: &Op) -> String {
    match &op.request {
        Request::Bodies { bodies, .. } => bodies
            .iter()
            .map(|b| format!("{} {}", b.mime, b.schema))
            .collect::<Vec<_>>()
            .join(" or "),
        other => format!("{other:?}"),
    }
}

#[test]
fn a_guard_for_a_part_of_the_paths() {
    let found = read(&[(
        "src/srv.cpp",
        r#"
#include <httplib.h>
static httplib::Server::HandlerResponse gate(const httplib::Request& q, httplib::Response& out) {
  if (q.path.rfind("/inner/", 0) == 0 && q.get_header_value("Authorization") != "Bearer x") {
    out.status = 401;
    return httplib::Server::HandlerResponse::Handled;
  }
  return httplib::Server::HandlerResponse::Unhandled;
}
int main() {
  httplib::Server srv;
  srv.set_pre_routing_handler(gate);
  srv.Get("/open", [](const httplib::Request&, httplib::Response& out) {
    out.set_content(nlohmann::json::array({{{"size", 8}, {"ratio", 0.5}}}).dump(), "application/json");
  });
  srv.Put("/inner/x", [](const httplib::Request& q, httplib::Response& out) { out.set_content(q.get_param_value("tone"), "text/plain"); });
  srv.Get(R"(/numbers/(\d+))", [](const httplib::Request&, httplib::Response& out) { out.status = 204; });
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        ["GET /numbers/{param1}", "GET /open", "PUT /inner/x"]
    );
    let open = op(&found, "GET", "/open");
    assert!(matches!(open.auth, Auth::None));
    assert_eq!(answer(&found, open, 200), ["ratio", "size"]);
    let number = op(&found, "GET", "/numbers/{param1}");
    assert_eq!(number.patterns["param1"], "\\d+");
    let inner = op(&found, "PUT", "/inner/x");
    assert!(needs(inner, &Scheme::Bearer));
    assert_eq!(
        (mime(inner), fields(&found, inner)),
        ("application/x-www-form-urlencoded", vec!["tone".to_owned()])
    );
    assert!(looks(&found).is_empty(), "{:?}", looks(&found));
}

#[test]
fn json_that_helpers_read_and_write() {
    let found = read(&[(
        "src/boats.cpp",
        r#"
#include <crow.h>
struct Sail { std::string cloth; double area; };
struct Boat { int id; std::vector<Sail> sails; };
crow::json::wvalue show(const Boat& boat) {
  crow::json::wvalue out;
  out["id"] = boat.id;
  for (size_t i = 0; i < boat.sails.size(); ++i) {
    out["sails"][i]["cloth"] = boat.sails[i].cloth;
    out["sails"][i]["area"] = boat.sails[i].area;
  }
  return out;
}
Boat take(const crow::json::rvalue& from) {
  Boat boat;
  boat.id = from["id"].i();
  for (const auto& one : from["sails"]) boat.sails.push_back({one["cloth"].s(), one["area"].d()});
  return boat;
}
int main() {
  crow::SimpleApp app;
  CROW_ROUTE(app, "/boats").methods("POST"_method, "SWAP"_method)([](const crow::request& req) {
    auto body = crow::json::load(req.body);
    std::vector<crow::json::wvalue> all;
    all.push_back(show(take(body)));
    return crow::response(201, crow::json::wvalue(all));
  });
}
"#,
    )]);
    assert_eq!(routes(&found), ["POST /boats", "SWAP /boats"]);
    let post = op(&found, "POST", "/boats");
    let sail = r#"{"type":"object","properties":{"cloth":{"type":"string"},"area":{"type":"number","format":"double"}}"#;
    assert!(sent(post).contains(sail), "{}", sent(post));
    let made = shown(post, 201);
    assert!(
        made.starts_with(
            r#"application/json {"type":"array","items":{"type":"object","properties":{"id""#
        ),
        "{made}"
    );
    assert!(made.contains(sail), "{made}");
}

#[test]
fn drogon_paths_and_what_it_answers_itself() {
    let found = read(&[
        ("src/at.h", "namespace at { inline constexpr char kUp[] = \"/up\"; const std::string kBase = \"/v2\"; }"),
        (
            "src/main.cc",
            r#"
#include <drogon/drogon.h>
#include "at.h"
using namespace drogon;
using Done = std::function<void(const HttpResponsePtr&)>;
int main() {
  app().registerHandler(at::kUp, [](const HttpRequestPtr&, Done&& done) { done(HttpResponse::newHttpResponse()); }, {Get, Options});
  app().registerHandler(at::kBase + "/keys", [](const HttpRequestPtr& req, Done&& done) {
    Json::Value all(Json::arrayValue);
    all.append(req->getOptionalParameter<int>("page").value_or(1));
    done(HttpResponse::newHttpJsonResponse(all));
  }, {Get});
  app().registerHandlerViaRegex("/k/([a-z]+)", [](const HttpRequestPtr&, Done&& done, std::string) {}, {Get});
}
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        ["GET /k/{param1}", "GET /up", "GET /v2/keys", "OPTIONS /up"]
    );
    assert_eq!(
        shown(op(&found, "GET", "/up"), 200),
        r#"text/html {"type":"string"}"#
    );
    assert_eq!(
        shown(op(&found, "OPTIONS", "/up"), 200),
        r#"text/plain {"type":"string"}"#
    );
    let keys = op(&found, "GET", "/v2/keys");
    assert_eq!(params(keys), ["query:page?"]);
    assert!(shown(keys, 200).contains("integer"), "{}", shown(keys, 200));
    assert!(looks(&found).is_empty(), "{:?}", looks(&found));
}

#[test]
fn lithium_values_without_a_type_of_their_own() {
    let found = read(&[(
        "src/main.cc",
        r#"
#include <lithium_http_server.hh>
using namespace li;
static auto blank() {
  return mmm(s::id = int(), s::knots = std::vector<decltype(mmm(s::kind = std::string(), s::turns = double()))>());
}
int main() {
  http_api api;
  api.post("/ropes") = [](http_request& request, http_response& response) {
    auto rope = blank();
    request.post_parameters(rope);
    response.write_json(rope);
  };
  api.get("/ropes/{{id}}") = [](http_request& request, http_response& response) {
    auto way = request.url_parameters(s::id = int());
    response.write_json(s::id = way.id);
  };
}
"#,
    )]);
    let post = op(&found, "POST", "/ropes");
    assert_eq!(answer(&found, post, 200), ["id", "knots"]);
    assert!(
        shown(post, 200).contains(r#""turns":{"type":"number","format":"double"}"#),
        "{}",
        shown(post, 200)
    );
    assert!(
        sent(post).contains("application/json") && sent(post).contains("x-www-form-urlencoded")
    );
    assert!(shown(op(&found, "GET", "/ropes/{id}"), 200).contains("integer"));
}

#[test]
fn oatpp_routes_without_a_controller() {
    let found = read(&[(
        "src/app.cpp",
        r#"
#include <oatpp/web/server/api/ApiController.hpp>
class NoteDto : public oatpp::DTO { DTO_INIT(NoteDto, DTO) DTO_FIELD(String, text); };
class Bell : public oatpp::web::server::HttpRequestHandler {
  std::shared_ptr<OutgoingResponse> handle(const std::shared_ptr<IncomingRequest>& request) override {
    return OutgoingResponse::createShared(Status::CODE_202, nullptr);
  }
};
class NoteController : public oatpp::web::server::api::ApiController {
public:
  NoteController() : ApiController(nullptr) {}
  ADD_CORS(keep)
  ENDPOINT("PUT", "/notes", keep, BODY_DTO(Object<NoteDto>, note)) { return createDtoResponse(Status::CODE_200, note); }
  ENDPOINT("POST", "/words", say, BODY_STRING(String, word)) { return createResponse(Status::CODE_204); }
};
void run() {
  auto router = oatpp::web::server::HttpRouter::createShared();
  router->addController(std::make_shared<NoteController>());
  router->route("GET", "/bell", std::make_shared<Bell>());
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        ["GET /bell", "OPTIONS /notes", "POST /words", "PUT /notes"]
    );
    assert_eq!(statuses(op(&found, "GET", "/bell")), [202]);
    assert_eq!(answer(&found, op(&found, "PUT", "/notes"), 200), ["text"]);
    assert_eq!(
        sent(op(&found, "POST", "/words")),
        r#"application/json {"type":"string"}"#
    );
}

#[test]
fn a_poco_factory_that_cuts_the_path() {
    let found = read(&[(
        "src/server.cpp",
        r#"
#include <Poco/Net/HTTPRequestHandler.h>
class Show : public HTTPRequestHandler {
  void handleRequest(HTTPServerRequest& request, HTTPServerResponse& response) override {
    Object::Ptr body = parser.parse(request.stream()).extract<Object::Ptr>();
    Object::Ptr out = new Object;
    out->set("title", body->getValue<std::string>("title"));
    out->set("parts", body->getArray("parts"));
    response.setContentType("application/json");
    Poco::JSON::Stringifier::stringify(out, response.send());
  }
};
class Factory : public HTTPRequestHandlerFactory {
  HTTPRequestHandler* createRequestHandler(const HTTPServerRequest& request) override {
    const std::string path = URI(request.getURI()).getPath();
    if (path.rfind("/films/", 0) == 0) {
      const std::string film = path.substr(7);
      if (request.getMethod() == "PUT") return new Show(film);
    }
    if (path == std::getenv("HOOK") && request.getMethod() == "POST") return new Show("");
    return nullptr;
  }
};
"#,
    )]);
    assert_eq!(routes(&found), ["PUT /films/{film}"]);
    let put = op(&found, "PUT", "/films/{film}");
    assert_eq!(fields(&found, put), ["parts", "title"]);
    assert_eq!(answer(&found, put, 200), ["parts", "title"]);
    assert_eq!(looks(&found).len(), 1, "{:?}", looks(&found));
    assert!(
        looks(&found)[0].starts_with("20 POST"),
        "{:?}",
        looks(&found)
    );
}

#[test]
fn pistache_routes_that_are_hidden_or_taken_away() {
    let found = read(&[(
        "src/api.cpp",
        r#"
#include <pistache/router.h>
using namespace Pistache;
static bool allowed(const Rest::Request& req, Http::ResponseWriter& out) {
  if (req.headers().tryGet<Http::Header::Authorization>()) return true;
  out.send(Http::Code::Unauthorized);
  return false;
}
void safe(const Rest::Request& req, Http::ResponseWriter out) { if (allowed(req, out)) out.send(Http::Code::No_Content); }
void done(const Rest::Request&, Http::ResponseWriter out) { out.send(Http::Code::No_Content); }
void setup() {
  Rest::Router router;
  Rest::Description desc("x", "1");
  desc.route(desc.get("/quiet")).bind(&done).hide();
  router.initFromDescription(desc);
  Rest::Routes::Get(router, "/safe", Rest::Routes::bind(&safe));
  Rest::Routes::Get(router, "/gone", Rest::Routes::bind(&done));
  Rest::Routes::Remove(router, Http::Method::Get, "/gone");
}
"#,
    )]);
    assert_eq!(routes(&found), ["GET /quiet", "GET /safe"]);
    assert!(matches!(op(&found, "GET", "/quiet").auth, Auth::None));
    assert!(!matches!(op(&found, "GET", "/safe").auth, Auth::None));
}

#[test]
fn a_listener_whose_handler_splits_the_path() {
    let found = read(&[(
        "src/svc.cpp",
        r#"
#include <cpprest/http_listener.h>
using namespace web; using namespace web::http; using web::http::experimental::listener::http_listener;
static void find(http_request request) {
  const auto parts = uri::split_path(request.relative_uri().path());
  if (parts.empty()) { request.reply(status_codes::OK, U("all")); return; }
  if (parts.size() == 1 && parts[0] == U("newest")) { request.reply(status_codes::Accepted); return; }
  if (parts.size() > 2) { request.reply(status_codes::NotFound); return; }
  const auto shelf = parts[0];
  request.reply(parts.size() == 2 ? status_codes::NoContent : status_codes::OK);
}
static void keep(http_request request) {
  request.extract_json().then([=](json::value body) { request.reply(status_codes::Created, json::value::number(body.at(U("depth")).as_integer())); });
}
int main() {
  const utility::string_t base = U("http://0.0.0.0:") + utility::conversions::to_string_t(std::getenv("PORT"));
  http_listener boxes(uri_builder(base).append_path(U("/boxes")).to_uri());
  boxes.support(methods::GET, find);
  boxes.support(U("STACK"), keep);
  std::vector<std::unique_ptr<http_listener>> more;
  more.push_back(std::make_unique<http_listener>(base + std::getenv("EXTRA")));
  more.back()->support(methods::POST, keep);
}
"#,
    )]);
    assert_eq!(
        routes(&found),
        [
            "GET /boxes",
            "GET /boxes/newest",
            "GET /boxes/{shelf}",
            "GET /boxes/{shelf}/{path2}",
            "STACK /boxes"
        ]
    );
    assert_eq!(statuses(op(&found, "GET", "/boxes/newest")), [202]);
    assert_eq!(statuses(op(&found, "GET", "/boxes/{shelf}/{path2}")), [204]);
    assert_eq!(fields(&found, op(&found, "STACK", "/boxes")), ["depth"]);
    assert_eq!(looks(&found).len(), 1, "{:?}", looks(&found));
    assert!(looks(&found)[0].starts_with("21 "), "{:?}", looks(&found));
}

#[test]
fn restinio_values_asked_for_in_a_condition() {
    let found = read(&[(
        "src/r.cpp",
        r#"
#include <restinio/all.hpp>
void setup(restinio::router::express_router_t<>& router) {
  router.http_get("/tides", [](const restinio::request_handle_t& req, auto) {
    const auto query = restinio::parse_query(req->header().query());
    const auto page = restinio::value_or<int>(query, "page", 1);
    if (const auto trace = req->header().opt_value_of("X-Trace")) log(*trace);
    return req->create_response().set_body(std::to_string(page)).done();
  });
  router.http_put("/tides", [](const restinio::request_handle_t& req, auto) {
    const auto form = restinio::parse_query(req->body());
    return req->create_response(restinio::status_no_content()).set_body(form["height"]).done();
  });
}
"#,
    )]);
    let get = op(&found, "GET", "/tides");
    assert_eq!(params(get), ["header:X-Trace?", "query:page?"]);
    assert_eq!(shown(get, 200), r#"text/plain {"type":"string"}"#);
    let put = op(&found, "PUT", "/tides");
    assert_eq!(
        (mime(put), fields(&found, put)),
        (
            "application/x-www-form-urlencoded",
            vec!["height".to_owned()]
        )
    );
    assert_eq!(shown(put, 204), "- ");
}

#[test]
fn a_server_of_its_own_around_the_one_of_the_library() {
    let found = read(&[
        (
            "src/hub.h",
            r#"
#include <httplib.h>
class Server {
public:
  static Server& only(const std::string& host = "x", int port = 1);
  void onGet(const std::string& at, const std::function<void(const httplib::Request&, httplib::Response&)>& run);
  void onPost(const std::string& at, const std::function<void(const httplib::Request&, httplib::Response&)>& run);
private:
  Server(const std::string& host, int port);
  std::unique_ptr<httplib::Server> web;
};
"#,
        ),
        (
            "src/hub.cpp",
            r#"
#include "hub.h"
Server& Server::only(const std::string& host, int port) { static Server one(host, port); return one; }
Server::Server(const std::string& host, int port) : port_(port) {}
void Server::onGet(const std::string& at, const std::function<void(const httplib::Request&, httplib::Response&)>& run) {
  web->Get(at.c_str(), [run](const httplib::Request& q, httplib::Response& out) { run(q, out); });
}
void Server::onPost(const std::string& at, const std::function<void(const httplib::Request&, httplib::Response&)>& run) {
  web->Post(at.c_str(), [run](const httplib::Request& q, httplib::Response& out) { run(q, out); });
}
"#,
        ),
        (
            "src/a.cpp",
            r#"
#include "hub.h"
void later() { Server::only().onPost("/nails", [](const httplib::Request&, httplib::Response& out) {}); }
void first() {
  Server& hub = Server::only("h");
  hub.onGet("/bolts", [](const httplib::Request&, httplib::Response& out) {});
  hub.only().onGet(R"(/bolts(\d+))", [](const httplib::Request&, httplib::Response& out) {});
  hub.onPost("/bolts", [](const httplib::Request&, httplib::Response& out) {});
  schedule("later", later);
}
int main() { first(); }
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        [
            "GET /bolts",
            "GET /bolts{param1}",
            "POST /bolts",
            "POST /nails"
        ]
    );
}

#[test]
fn a_member_that_is_the_router_and_is_used_before_it_is_declared() {
    let found = read(&[(
        "src/box.cpp",
        r#"
#include "httplib.h"
namespace shop {
class Box {
public:
  Box() { set(); }
  void set() { s.Get("/lids", [](const httplib::Request&, httplib::Response& out) { out.set_content("x", "text/plain"); }); }
private:
  httplib::Server s;
};
}
int main() { shop::Box box; }
"#,
    )]);
    assert_eq!(routes(&found), ["GET /lids"]);
}

#[test]
fn a_listener_that_a_base_class_opens() {
    let found = read(&[
        (
            "src/base.cpp",
            r#"
#include <cpprest/http_listener.h>
class Base {
protected:
  http_listener ear;
public:
  void at(const std::string& value) {
    uri given(value);
    uri_builder b;
    b.set_scheme(given.scheme());
    b.set_path(given.path());
    ear = http_listener(b.to_uri());
  }
  pplx::task<void> open() { wire(); return ear.open(); }
  virtual void wire() {}
  std::vector<utility::string_t> partsOf(const http_request& m) {
    auto rest = uri::decode(m.relative_uri().path());
    return uri::split_path(rest);
  }
};
"#,
        ),
        (
            "src/desk.cpp",
            r#"
#include <cpprest/http_listener.h>
class Desk : public Base {
  void wire() override {
    ear.support(methods::GET, std::bind(&Desk::get, this, std::placeholders::_1));
    ear.support(methods::PUT, std::bind(&Desk::put, this, std::placeholders::_1));
  }
  void get(http_request m) {
    auto parts = partsOf(m);
    if (!parts.empty()) {
      if (parts[0] == "drawer" && parts[1] == "top") { m.reply(status_codes::OK); }
    } else {
      m.reply(status_codes::NotFound);
    }
  }
  void put(http_request m) { m.reply(status_codes::NotImplemented); }
};
int main() { Desk d; d.at("http://any:80/v1/desk"); d.open().wait(); }
"#,
        ),
    ]);
    assert_eq!(routes(&found), ["GET /v1/desk/drawer/top"]);
}

#[test]
fn poco_with_a_table_and_handlers_made_by_name() {
    let found = read(&[(
        "src/routes.cpp",
        r#"
#include <Poco/Net/HTTPRequestHandlerFactory.h>
using namespace Poco::Net;
class Refuse : public HTTPRequestHandler {
public:
  void handleRequest(HTTPServerRequest& q, HTTPServerResponse& a) override {
    if (q.getMethod() == HTTPRequest::HTTP_GET) { get(q, a); return; }
    if (q.getMethod() == HTTPRequest::HTTP_DELETE) { del(q, a); return; }
  }
  virtual void get(HTTPServerRequest&, HTTPServerResponse& a) { a.setStatus(HTTPResponse::HTTP_METHOD_NOT_ALLOWED); }
  virtual void del(HTTPServerRequest&, HTTPServerResponse& a) { a.setStatus(HTTPResponse::HTTP_METHOD_NOT_ALLOWED); }
};
class Pens : public Refuse {
  void get(HTTPServerRequest&, HTTPServerResponse& a) override { a.setStatus(HTTPResponse::HTTP_OK); a.send(); }
};
class Paths : public HTTPRequestHandlerFactory {
  std::map<std::string, std::string> table;
public:
  Paths() { table["/pens"] = "Pens"; }
  HTTPRequestHandler* createRequestHandler(const HTTPServerRequest& q) override { return pick(q.getURI()); }
  HTTPRequestHandler* pick(const std::string& at) {
    auto it = table.find(at);
    if (it == table.end()) return nullptr;
    if (it->second == "Pens") return new Pens();
    return nullptr;
  }
};
"#,
    )]);
    assert_eq!(routes(&found), ["GET /pens"]);
}

#[test]
fn userver_with_a_name_in_braces_and_a_template_of_the_config() {
    let found = read(&[
        (
            "src/spoons.hpp",
            r#"
#include <userver/server/handlers/http_handler_base.hpp>
namespace one { class Handler final : public userver::server::handlers::HttpHandlerBase {
public:
  static constexpr std::string_view kName{"handler-spoons"};
  std::string HandleRequestThrow(const userver::server::http::HttpRequest& q, userver::server::request::RequestContext&) const override;
}; }
namespace two { class Handler final : public userver::server::handlers::HttpHandlerBase {
public:
  static constexpr std::string_view kName{"handler-forks"};
  std::string HandleRequestThrow(const userver::server::http::HttpRequest& q, userver::server::request::RequestContext&) const override;
}; }
"#,
        ),
        (
            "configs/static_config.yaml.in",
            r#"
components_manager:
  components:
    handler-spoons:
      path: /spoons
      method: GET,POST
      task_processor: main
    handler-forks:
      path: /forks/{id}
      method: DELETE
      task_processor: main
"#,
        ),
    ]);
    assert_eq!(
        routes(&found),
        ["DELETE /forks/{id}", "GET /spoons", "POST /spoons"]
    );
}

#[test]
fn drogon_methods_behind_a_regular_expression() {
    let found = read(&[(
        "src/Caps.h",
        r#"
#include <drogon/HttpController.h>
using namespace drogon;
class Caps : public HttpController<Caps> {
public:
  METHOD_LIST_BEGIN
  ADD_METHOD_VIA_REGEX(Caps::one, "/caps/([0-9]+)/lid", Get);
  ADD_METHOD_VIA_REGEX(Caps::any, "/caps(/red|/blue)?", Get);
  METHOD_LIST_END
  void one(const HttpRequestPtr& q, std::function<void(const HttpResponsePtr&)>&& done, std::string number) {}
  void any(const HttpRequestPtr& q, std::function<void(const HttpResponsePtr&)>&& done) {}
};
"#,
    )]);
    assert_eq!(routes(&found), ["GET /caps/{param1}/lid"]);
    let one = op(&found, "GET", "/caps/{param1}/lid");
    assert_eq!(one.patterns["param1"], "[0-9]+");
    assert_eq!(looks(&found), ["8 /caps(/red|/blue)? (Caps)"]);
}

#[test]
fn addresses_from_settings_of_the_command_line() {
    let found = read(&[(
        "main.cpp",
        r#"
#include <cpprest/http_listener.h>
#include <gflags/gflags.h>
using namespace web::http;
using namespace web::http::experimental::listener;
DEFINE_string(host, "http://localhost", "address");
ABSL_FLAG(std::string, port, "8080", "port");
void all(http_request request) { request.reply(status_codes::OK); }
int main() {
  std::string at = FLAGS_host + ":" + absl::GetFlag(FLAGS_port);
  http_listener pens(at + "/pens");
  pens.support(methods::GET, all);
}
"#,
    )]);
    assert_eq!(routes(&found), ["GET /pens"]);
}

#[test]
fn routes_from_values_of_the_library() {
    let main = r#"
#include <httplib.h>
#define ROOT "/v1"
void add(httplib::Server& app, const std::string& verb, const std::string& path) {
  if (verb == "GET") app.Get(path, show);
  else if (verb == "POST") app.Post(path, show);
  else app.Delete(path, show);
}
int main() {
  httplib::Server app;
  app.Get(ROOT "/pens", show);
  std::map<std::string, httplib::Server::Handler> all{{"/caps", show}, {"/inks", show}};
  for (const auto& [path, f] : all) app.Get(path, f);
  for (const auto& one : all) app.Put(one.first, one.second);
  std::vector<std::string> more{"/lids"};
  std::for_each(more.begin(), more.end(), [&](const auto& path) { app.Post(path, show); });
  add(app, "GET", "/boxes");
  add(app, "POST", "/bags");
}
"#;
    let found = read(&[("main.cpp", main)]);
    assert_eq!(
        routes(&found),
        [
            "GET /boxes",
            "GET /caps",
            "GET /inks",
            "GET /v1/pens",
            "POST /bags",
            "POST /lids",
            "PUT /caps",
            "PUT /inks"
        ]
    );
}

#[test]
fn restbed_resources_and_a_framework_without_routes() {
    let main = r#"
#include <restbed>
using namespace restbed;
void show(const std::shared_ptr<Session> session) {
  const auto request = session->get_request();
  const auto ink = request->get_query_parameter("ink");
  session->close(200, "ok");
}
int main() {
  auto pens = std::make_shared<Resource>();
  pens->set_paths({"/pens", "/pens/{id: [0-9]+}"});
  pens->set_method_handler("GET", show);
  auto settings = std::make_shared<Settings>();
  settings->set_root("/shop");
  Service service;
  service.publish(pens);
  service.start(settings);
}
"#;
    let found = read(&[("main.cpp", main)]);
    assert_eq!(routes(&found), ["GET /shop/pens", "GET /shop/pens/{id}"]);
    let found = read(&[(
        "main.cpp",
        "int main() { crow::SimpleApp app; START_ALL(app); }",
    )]);
    assert_eq!(found.needs_look.len(), 1);
    assert_eq!(found.needs_look[0].text, "Crow");
}
