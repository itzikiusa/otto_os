//! Whole small services, one per framework or shape of code.

use serde_json::{json, Value};

use crate::{read_repo, FieldOrigin, ReadOptions, RepoApi};

const MOD: &str = "module example.test/shelf\n\ngo 1.22\n";

pub(super) fn read(files: &[(&str, &str)]) -> RepoApi {
    let dir = tempfile::tempdir().expect("temp folder");
    std::fs::write(dir.path().join("go.mod"), MOD).expect("go.mod");
    for (name, text) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().expect("folder")).expect("folder");
        std::fs::write(path, text).expect("file");
    }
    let api = read_repo(dir.path(), &ReadOptions::default()).expect("read");
    assert_eq!(crate::validate(&api.spec), Vec::<String>::new());
    api
}

pub(super) fn keys(api: &RepoApi) -> Vec<String> {
    let mut out: Vec<String> = api
        .operations
        .iter()
        .map(|o| format!("{} {}", o.method, o.path))
        .collect();
    out.sort();
    out
}

fn op<'a>(api: &'a RepoApi, method: &str, path: &str) -> &'a Value {
    let op = &api.spec["paths"][path][method];
    assert!(op.is_object(), "{method} {path} in {:?}", keys(api));
    op
}

fn body(api: &RepoApi, holder: &Value) -> Value {
    crate::deref(&api.spec, &holder["content"]["application/json"]["schema"])
}

#[test]
fn fiber_types_parameters_answers_and_login() {
    let api = read(&[
        (
            "types/types.go",
            r#"package types

import "time"

type Kind string

const (
	Paper Kind = "paper"
	Audio Kind = "audio"
)

type Base struct {
	ID int64 `json:"id"`
}

type Book struct {
	Base
	Title   string            `json:"title" validate:"required,min=2"`
	Kind    Kind              `json:"kind"` // How it is read
	Tags    []string          `json:"tags,omitempty"`
	Extra   map[string]int    `json:"extra"`
	Next    *Book             `json:"next"`
	Added   time.Time         `json:"added"`
	hidden  string
	Skipped string            `json:"-"`
}

type Envelope struct {
	Status string      `json:"status"`
	Data   interface{} `json:"data"`
}
"#,
        ),
        (
            "api/api.go",
            r#"package api

import (
	"strconv"

	"example.test/shelf/types"
	"github.com/gofiber/fiber/v2"
)

func needsToken(c *fiber.Ctx) error {
	if c.Get("X-Shelf-Token") == "" {
		return c.Status(fiber.StatusUnauthorized).JSON(fiber.Map{"error": "no token"})
	}
	return c.Next()
}

type Handler struct{}

func (h *Handler) create(c *fiber.Ctx) error {
	var book types.Book
	if err := c.BodyParser(&book); err != nil {
		return c.Status(400).JSON(fiber.Map{"error": err.Error()})
	}
	return c.Status(fiber.StatusCreated).JSON(types.Envelope{Status: "ok", Data: book})
}

func (h *Handler) list(c *fiber.Ctx) error {
	shelf, err := strconv.Atoi(c.Params("shelf"))
	if err != nil {
		return fiber.NewError(fiber.StatusNotFound, "no shelf")
	}
	_ = c.Query("sort", "title")
	_ = shelf
	return c.JSON([]types.Book{})
}

func Register(app *fiber.App) {
	h := &Handler{}
	v1 := app.Group("/v1", needsToken)
	v1.Post("/books", h.create)
	app.Get("/shelves/:shelf/books", h.list)
}
"#,
        ),
    ]);
    assert_eq!(keys(&api), ["GET /shelves/{shelf}/books", "POST /v1/books"]);
    let create = op(&api, "post", "/v1/books");
    let request = body(&api, &create["requestBody"]);
    let fields = &request["properties"];
    assert_eq!(fields["id"]["type"], "integer");
    assert_eq!(fields["title"]["minLength"], 2);
    assert_eq!(fields["kind"]["enum"], json!(["paper", "audio"]));
    assert_eq!(fields["added"]["format"], "date-time");
    assert_eq!(fields["tags"]["type"], "array");
    assert_eq!(fields["extra"]["additionalProperties"]["type"], "integer");
    assert_eq!(request["required"], json!(["title"]));
    assert!(fields.get("hidden").is_none() && fields.get("Skipped").is_none());
    let created = body(&api, &create["responses"]["201"]);
    assert_eq!(created["properties"]["data"]["type"], "object");
    let refused = body(&api, &create["responses"]["401"]);
    assert_eq!(refused["properties"]["error"]["type"], "string");
    assert!(create["responses"]["400"].is_object());
    assert_eq!(create["security"], json!([{"X-Shelf-Token": []}]));
    let source = &create["x-otto-source"];
    assert_eq!(source["file"], "api/api.go");
    assert_eq!(source["line"], 40);
    assert_eq!(source["framework"], "fiber");

    let list = op(&api, "get", "/shelves/{shelf}/books");
    assert_eq!(list["parameters"][0]["schema"]["type"], "integer");
    assert_eq!(list["parameters"][1]["name"], "sort");
    assert_eq!(list["parameters"][1]["schema"]["default"], "title");
    assert_eq!(body(&api, &list["responses"]["200"])["type"], "array");
    assert!(list["responses"]["404"].is_object());
    assert_eq!(list["security"], json!([]));
    assert!(api.needs_look.is_empty(), "{:?}", api.needs_look);
}

#[test]
fn a_wrapper_of_the_repository_is_followed() {
    let api = read(&[(
        "main.go",
        r#"package main

import "github.com/gofiber/fiber/v2"

type Reply[T any] struct {
	Data T `json:"data"`
}

type AddBook struct {
	Title string `json:"title"`
}

type Added struct {
	ID string `json:"id"`
}

func typed[In any, Out any](run func(in In) (Out, error)) fiber.Handler {
	return func(c *fiber.Ctx) error {
		var in In
		if err := c.BodyParser(&in); err != nil {
			return c.SendStatus(422)
		}
		out, err := run(in)
		if err != nil {
			return c.SendStatus(500)
		}
		return c.Status(200).JSON(Reply[Out]{Data: out})
	}
}

func add(in AddBook) (Added, error) { return Added{}, nil }

func main() {
	app := fiber.New()
	app.Post("/books", typed(add))
}
"#,
    )]);
    let post = op(&api, "post", "/books");
    let request = body(&api, &post["requestBody"]);
    assert_eq!(request["properties"]["title"]["type"], "string");
    let reply = body(&api, &post["responses"]["200"]);
    assert_eq!(
        reply["properties"]["data"]["properties"]["id"]["type"],
        "string"
    );
    assert!(post["responses"]["422"].is_object());
}

#[test]
fn net_http_patterns_and_methods_checked_in_the_handler() {
    let api = read(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
)

type Book struct {
	Title string `json:"title"`
}

func getBook(w http.ResponseWriter, r *http.Request) {
	id := r.PathValue("id")
	if id == "" {
		http.Error(w, "no id", http.StatusBadRequest)
		return
	}
	w.Header().Set("Content-Type", "application/json")
	json.NewEncoder(w).Encode(Book{Title: id})
}

func books(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		http.Error(w, "no", http.StatusMethodNotAllowed)
		return
	}
	var book Book
	json.NewDecoder(r.Body).Decode(&book)
	w.WriteHeader(http.StatusCreated)
}

func main() {
	mux := http.NewServeMux()
	mux.HandleFunc("GET /books/{id}", getBook)
	mux.HandleFunc("/books", books)
	http.ListenAndServe(":8080", mux)
}
"#,
    )]);
    assert_eq!(keys(&api), ["GET /books/{id}", "POST /books"]);
    let get = op(&api, "get", "/books/{id}");
    assert_eq!(
        body(&api, &get["responses"]["200"])["properties"]["title"]["type"],
        "string"
    );
    assert!(get["responses"]["400"].is_object());
    let post = op(&api, "post", "/books");
    assert_eq!(
        body(&api, &post["requestBody"])["properties"]["title"]["type"],
        "string"
    );
    assert!(post["responses"]["201"].is_object());
}

#[test]
fn gin_echo_chi_and_mux_routes() {
    let api = read(&[
        (
            "gin/gin.go",
            r#"package gin

import "github.com/gin-gonic/gin"

type Loan struct {
	Days int `json:"days" binding:"required,gte=1"`
}

type Page struct {
	Limit int `form:"limit"`
}

func Routes() *gin.Engine {
	r := gin.New()
	loans := r.Group("/loans")
	{
		loans.POST("", func(c *gin.Context) {
			var loan Loan
			if err := c.ShouldBindJSON(&loan); err != nil {
				c.JSON(400, gin.H{"error": err.Error()})
				return
			}
			c.JSON(201, loan)
		})
		loans.GET("/*rest", func(c *gin.Context) {
			var page Page
			_ = c.ShouldBindQuery(&page)
			c.String(200, "ok")
		})
	}
	return r
}
"#,
        ),
        (
            "echo/echo.go",
            r#"package echo

import (
	"net/http"

	"github.com/labstack/echo/v4"
)

func Routes(e *echo.Echo) {
	g := e.Group("/lamps")
	g.DELETE("/:id", func(c echo.Context) error {
		if c.Param("id") == "0" {
			return echo.NewHTTPError(http.StatusNotFound, "gone")
		}
		return c.NoContent(http.StatusNoContent)
	})
}
"#,
        ),
        (
            "chi/chi.go",
            r#"package chi

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func Routes() http.Handler {
	r := chi.NewRouter()
	r.Route("/rooms", func(r chi.Router) {
		r.Get("/", list)
		r.Patch("/{room}", list)
	})
	return r
}

func list(w http.ResponseWriter, r *http.Request) { w.WriteHeader(200) }
"#,
        ),
        (
            "mux/mux.go",
            r#"package mux

import (
	"net/http"

	"github.com/gorilla/mux"
)

func Routes() {
	r := mux.NewRouter()
	s := r.PathPrefix("/doors").Subrouter()
	s.HandleFunc("/{id:[0-9]+}", open).Methods("GET", "PUT")
}

func open(w http.ResponseWriter, r *http.Request) { w.WriteHeader(204) }
"#,
        ),
    ]);
    assert_eq!(
        keys(&api),
        [
            "DELETE /lamps/{id}",
            "GET /doors/{id}",
            "GET /loans/{rest}",
            "GET /rooms",
            "PATCH /rooms/{room}",
            "POST /loans",
            "PUT /doors/{id}",
        ]
    );
    let loan = op(&api, "post", "/loans");
    let schema = body(&api, &loan["requestBody"]);
    assert_eq!(schema["properties"]["days"]["minimum"], 1);
    assert_eq!(schema["required"], json!(["days"]));
    let page = op(&api, "get", "/loans/{rest}");
    assert_eq!(page["parameters"][1]["name"], "limit");
    let lamp = op(&api, "delete", "/lamps/{id}");
    assert!(lamp["responses"]["204"].is_object());
    let gone = body(&api, &lamp["responses"]["404"]);
    assert_eq!(gone["properties"]["message"]["type"], "string");
}

#[test]
fn a_path_only_known_at_run_time_needs_a_look() {
    let api = read(&[(
        "main.go",
        r#"package main

import (
	"os"

	"github.com/gofiber/fiber/v2"
)

func main() {
	app := fiber.New()
	app.Get("/healthz", ok)
	app.Get(os.Getenv("SHELF_PATH"), ok)
}

func ok(c *fiber.Ctx) error { return c.SendString("ok") }
"#,
    )]);
    assert_eq!(keys(&api), ["GET /healthz"]);
    assert_eq!(api.needs_look.len(), 1, "{:?}", api.needs_look);
    assert_eq!(api.needs_look[0].line, 12);
}

#[test]
fn what_cannot_be_read_is_unknown_and_not_guessed() {
    let api = read(&[(
        "main.go",
        r#"package main

import (
	"github.com/gofiber/fiber/v2"
	"private.test/kit/handlers"
)

func main() {
	app := fiber.New()
	app.Post("/books", handlers.AddBook)
}
"#,
    )]);
    assert_eq!(keys(&api), ["POST /books"]);
    let first = &api.operations[0];
    assert_eq!(
        (first.request, first.response, first.auth),
        (
            FieldOrigin::Unknown,
            FieldOrigin::Unknown,
            FieldOrigin::Unknown
        )
    );
    assert!(op(&api, "post", "/books").get("requestBody").is_none());
}

#[test]
fn huma_restful_and_go_zero_state_their_operations() {
    let api = read(&[
        (
            "huma/huma.go",
            r#"package huma

import (
	"context"

	"github.com/danielgtaylor/huma/v2"
	"github.com/danielgtaylor/huma/v2/adapters/humachi"
	"github.com/go-chi/chi/v5"
)

type In struct {
	ID    string `path:"id"`
	Limit int    `query:"limit" minimum:"1" default:"10"`
}

type Out struct {
	Body struct {
		Title string `json:"title"`
	}
}

func Routes() {
	router := chi.NewMux()
	api := humachi.New(router, huma.DefaultConfig("Shelves", "1.0.0"))
	huma.Get(api, "/plants/{id}", func(ctx context.Context, in *In) (*Out, error) {
		return nil, nil
	})
}
"#,
        ),
        (
            "restful/restful.go",
            r#"package restful

import "github.com/emicklei/go-restful/v3"

type Chair struct {
	Legs int `json:"legs"`
}

func Routes() {
	ws := new(restful.WebService)
	ws.Path("/chairs")
	ws.Route(ws.GET("/{chair}").To(find).
		Doc("Find a chair").
		Param(ws.PathParameter("chair", "which one").DataType("integer")).
		Returns(200, "OK", Chair{}))
	restful.Add(ws)
}

func find(req *restful.Request, resp *restful.Response) {}
"#,
        ),
        (
            "zero/zero.go",
            r#"package zero

import (
	"net/http"

	"github.com/zeromicro/go-zero/rest"
	"github.com/zeromicro/go-zero/rest/httpx"
)

type Req struct {
	Name string `json:"name"`
}

func Routes(server *rest.Server) {
	server.AddRoutes(
		[]rest.Route{
			{Method: http.MethodPost, Path: "/carpets", Handler: add()},
		},
		rest.WithJwt("secret"),
		rest.WithPrefix("/v1"),
	)
}

func add() http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		var req Req
		if err := httpx.Parse(r, &req); err != nil {
			httpx.ErrorCtx(r.Context(), w, err)
			return
		}
		httpx.OkJsonCtx(r.Context(), w, req)
	}
}
"#,
        ),
    ]);
    assert_eq!(
        keys(&api),
        [
            "GET /chairs/{chair}",
            "GET /plants/{id}",
            "POST /v1/carpets"
        ]
    );
    let plant = op(&api, "get", "/plants/{id}");
    assert_eq!(plant["parameters"][1]["schema"]["minimum"], 1);
    assert_eq!(
        body(&api, &plant["responses"]["200"])["properties"]["title"]["type"],
        "string"
    );
    let chair = op(&api, "get", "/chairs/{chair}");
    assert_eq!(chair["summary"], "Find a chair");
    assert_eq!(chair["parameters"][0]["schema"]["type"], "integer");
    let carpet = op(&api, "post", "/v1/carpets");
    assert_eq!(carpet["security"], json!([{"bearerAuth": []}]));
    assert_eq!(
        body(&api, &carpet["requestBody"])["required"],
        json!(["name"])
    );
}

#[test]
fn comments_fill_gaps_and_point_at_routes_nobody_registers() {
    let api = read(&[(
        "main.go",
        r#"package main

import (
	"github.com/gofiber/fiber/v2"
	"private.test/kit/web"
)

// @BasePath /api
func main() {
	app := fiber.New()
	app.Post("/api/books", add)
}

type Book struct {
	Title string `json:"title"`
}

// add stores a book.
// @Summary Store a book
// @Param book body Book true "the book"
// @Success 201 {object} Book
// @Router /books [post]
func add(c *fiber.Ctx) error { return web.Handle(c) }

// old is not in use.
// @Summary Old
// @Router /old [get]
func old(c *fiber.Ctx) error { return nil }
"#,
    )]);
    let post = op(&api, "post", "/api/books");
    assert_eq!(post["summary"], "Store a book");
    assert!(body(&api, &post["requestBody"])["properties"]["title"].is_object());
    assert!(post["responses"]["201"].is_object());
    assert_eq!(api.needs_look.len(), 1, "{:?}", api.needs_look);
    assert_eq!(api.needs_look[0].text, "GET /api/old");
}

#[test]
fn httprouter_and_hertz_routes() {
    let api = read(&[
        (
            "plain/plain.go",
            r#"package plain

import (
	"encoding/json"
	"net/http"

	"github.com/julienschmidt/httprouter"
)

type Shelf struct {
	Name string `json:"name"`
}

func Routes() http.Handler {
	router := httprouter.New()
	router.GET("/shelves/:shelf", show)
	router.HandlerFunc("DELETE", "/files/*rest", remove)
	return router
}

func show(w http.ResponseWriter, r *http.Request, ps httprouter.Params) {
	json.NewEncoder(w).Encode(Shelf{Name: ps.ByName("shelf")})
}

func remove(w http.ResponseWriter, r *http.Request) { w.WriteHeader(204) }
"#,
        ),
        (
            "fast/fast.go",
            r#"package fast

import (
	"context"

	"github.com/cloudwego/hertz/pkg/app"
	"github.com/cloudwego/hertz/pkg/app/server"
)

type Lamp struct {
	Watts int `json:"watts"`
}

func Run() {
	h := server.Default()
	g := h.Group("/v2")
	g.POST("/lamps", func(ctx context.Context, c *app.RequestContext) {
		var lamp Lamp
		if err := c.BindJSON(&lamp); err != nil {
			c.String(400, err.Error())
			return
		}
		c.JSON(201, lamp)
	})
	h.Spin()
}
"#,
        ),
    ]);
    assert_eq!(
        keys(&api),
        [
            "DELETE /files/{rest}",
            "GET /shelves/{shelf}",
            "POST /v2/lamps"
        ]
    );
    let shelf = op(&api, "get", "/shelves/{shelf}");
    assert_eq!(shelf["x-otto-source"]["framework"], "httprouter");
    // Without a header Go calls JSON plain text.
    let shown = &shelf["responses"]["200"]["content"]["text/plain"]["schema"];
    let shown = crate::deref(&api.spec, shown);
    assert_eq!(shown["properties"]["name"]["type"], "string");
    assert!(op(&api, "delete", "/files/{rest}")["responses"]["204"].is_object());
    let lamp = op(&api, "post", "/v2/lamps");
    assert_eq!(lamp["x-otto-source"]["framework"], "hertz");
    for holder in [&lamp["requestBody"], &lamp["responses"]["201"]] {
        assert_eq!(body(&api, holder)["properties"]["watts"]["type"], "integer");
    }
    assert!(lamp["responses"]["400"].is_object());
}

#[test]
fn iris_and_beego_routes() {
    let api = read(&[
        (
            "party/party.go",
            r#"package party

import "github.com/kataras/iris/v12"

type Chair struct {
	Legs int `json:"legs"`
}

func Routes() *iris.Application {
	app := iris.New()
	chairs := app.Party("/chairs")
	chairs.Get("/{id:uint64}", func(ctx iris.Context) {
		ctx.JSON(Chair{Legs: 4})
	})
	chairs.Post("/", func(ctx iris.Context) {
		var chair Chair
		if err := ctx.ReadJSON(&chair); err != nil {
			ctx.StopWithStatus(400)
			return
		}
		ctx.StatusCode(201)
		ctx.JSON(chair)
	})
	return app
}
"#,
        ),
        (
            "bee/bee.go",
            r#"package bee

import "github.com/beego/beego/v2/server/web"

type Door struct {
	Open bool `json:"open"`
}

type DoorController struct {
	web.Controller
}

func (d *DoorController) One() {
	d.Data["json"] = Door{Open: true}
	d.ServeJSON()
}

func (d *DoorController) Add() {
	d.Ctx.Output.SetStatus(201)
}

func Routes() {
	web.Router("/doors/:id", &DoorController{}, "get:One;post:Add")
}
"#,
        ),
    ]);
    assert_eq!(
        keys(&api),
        [
            "GET /chairs/{id}",
            "GET /doors/{id}",
            "POST /chairs",
            "POST /doors/{id}",
        ]
    );
    let chair = op(&api, "post", "/chairs");
    assert_eq!(chair["x-otto-source"]["framework"], "iris");
    for holder in [&chair["requestBody"], &chair["responses"]["201"]] {
        assert_eq!(body(&api, holder)["properties"]["legs"]["type"], "integer");
    }
    let door = op(&api, "get", "/doors/{id}");
    assert_eq!(door["x-otto-source"]["framework"], "beego");
    assert_eq!(
        body(&api, &door["responses"]["200"])["properties"]["open"]["type"],
        "boolean"
    );
}

/// The remarks of a reading as `line reason`.
pub(super) fn looks(api: &RepoApi) -> Vec<String> {
    api.needs_look
        .iter()
        .map(|n| format!("{} {}", n.line, n.reason))
        .collect()
}

fn service(rest: &str) -> RepoApi {
    let head = "package main\n\nimport \"github.com/gofiber/fiber/v2\"\n\n\
                func ok(c *fiber.Ctx) error { return c.SendString(\"ok\") }\n\n";
    read(&[("main.go", &format!("{head}{rest}"))])
}

#[test]
fn a_filter_that_passes_on_in_another_function_is_no_route() {
    let api = read(&[
        ("go.mod", "module bakery.test/shop\n\ngo 1.22\n"),
        (
            "guard/guard.go",
            r#"package guard

import "github.com/gofiber/fiber/v2"

type Desk struct{}

func (d *Desk) let(label string, c *fiber.Ctx) error {
	if c.Get("X-Badge") != label {
		return c.SendStatus(401)
	}
	return c.Next()
}

func Badge(app *fiber.App, path string, d *Desk) {
	app.All(path, func(c *fiber.Ctx) error { return d.let("baker", c) })
}

func Shift(app *fiber.App, path string) {
	app.All(path, func(c *fiber.Ctx) error { return onShift(c) })
}

func onShift(c *fiber.Ctx) error { return c.Next() }
"#,
        ),
        (
            "main.go",
            r#"package main

import (
	"bakery.test/shop/guard"
	"github.com/gofiber/fiber/v2"
)

type rows struct{}

func (r *rows) Next() bool { return false }

func list(c *fiber.Ctx, r *rows) error {
	for r.Next() {
	}
	return c.SendStatus(200)
}

func main() {
	app := fiber.New()
	guard.Badge(app, "/loaves", &guard.Desk{})
	guard.Shift(app, "/loaves")
	app.Get("/loaves", func(c *fiber.Ctx) error { return list(c, &rows{}) })
	app.All("/crumbs", func(c *fiber.Ctx) error { return list(c, &rows{}) })
	app.Listen(":80")
}
"#,
        ),
    ]);
    let found: Vec<(&str, &str)> = api
        .operations
        .iter()
        .map(|o| (o.method.as_str(), o.path.as_str()))
        .collect();
    assert_eq!(found[0], ("GET", "/loaves"));
    assert_eq!(found.iter().filter(|(_, p)| *p == "/loaves").count(), 1);
    assert!(found[1..].iter().all(|(_, p)| *p == "/crumbs"), "{found:?}");
    assert!(found.len() > 2, "{found:?}");
    assert!(api.needs_look.is_empty(), "{:?}", api.needs_look);
    // What the filters ask for still belongs to the route behind them.
    let list = op(&api, "get", "/loaves");
    assert!(list["responses"]["401"].is_object(), "{list}");
}

#[test]
fn a_table_of_routes_from_a_function_or_a_method_is_read() {
    let api = read(&[
        ("go.mod", "module bakery.test/shop\n\ngo 1.22\n"),
        (
            "main.go",
            r#"package main

import (
	"os"

	"github.com/gofiber/fiber/v2"
)

type stop struct {
	path    string
	method  string
	extra   string
	handler fiber.Handler
}

type Oven struct{ bulk *Bulk }

type Bulk struct{}

// Only made when the shop has a second oven.
func newBulk() *Bulk {
	if os.Getenv("SECOND") == "" {
		return nil
	}
	return &Bulk{}
}

func (o *Oven) bake(c *fiber.Ctx) error { return c.SendStatus(202) }

func (o *Oven) night() []stop {
	return []stop{{path: "/night", method: fiber.MethodPost, handler: o.bake}}
}

func day(o *Oven) []stop {
	return []stop{
		{path: "/day", method: fiber.MethodPost, handler: o.bake},
		{path: "/day", method: fiber.MethodGet, handler: o.bake},
	}
}

func mount(app *fiber.App, stops []stop) {
	for i := range stops {
		one := stops[i]
		if one.extra != "" {
			guard(app, one.path, one.method)
		}
		app.Add(one.method, one.path, one.handler)
	}
}

func guard(app *fiber.App, path string, methods ...string) {
	for _, method := range methods {
		app.Add(method, path, func(c *fiber.Ctx) error { return c.Next() })
	}
}

func (o *Oven) Register(app *fiber.App) {
	mount(app, day(o))
	mount(app, o.night())
	stops := []stop{{path: "/loaves", method: fiber.MethodGet, handler: o.bake}}
	if o.bulk != nil {
		stops = append(stops, stop{path: "/bulk", method: fiber.MethodPost, extra: "x", handler: o.bake})
	}
	stops = append(stops, stop{path: "/crumbs", method: fiber.MethodPut, handler: o.bake})
	mount(app, stops)
}

func main() {
	app := fiber.New()
	oven := &Oven{bulk: newBulk()}
	oven.Register(app)
	app.Listen(":80")
}
"#,
        ),
    ]);
    assert!(api.needs_look.is_empty(), "{:?}", api.needs_look);
    assert_eq!(
        keys(&api),
        [
            "GET /day",
            "GET /loaves",
            "POST /bulk",
            "POST /day",
            "POST /night",
            "PUT /crumbs",
        ]
    );
}

#[test]
fn hosts_and_patterns_tell_routes_apart() {
    let gorilla = read(&[
        ("go.mod", "module seeds.test/shop\n\ngo 1.22\n"),
        (
            "main.go",
            r#"package main

import (
	"net/http"

	"github.com/gorilla/mux"
)

func answer(w http.ResponseWriter, r *http.Request) { w.WriteHeader(204) }

func main() {
	r := mux.NewRouter()
	r.HandleFunc("/seeds/{word:popular|new}", answer).Methods("GET")
	r.HandleFunc("/seeds/{id:[0-9]+}", answer).Methods("GET")
	r.HandleFunc("/seeds/{number:[0-9]+}", answer).Methods("GET")
	a := r.Host("www.a.example").Subrouter()
	a.HandleFunc("/offers", answer).Methods("GET")
	r.Path("/offers").Host("www.b.example").HandlerFunc(answer).Methods("GET")
	http.ListenAndServe(":80", r)
}
"#,
        ),
    ]);
    let found: Vec<&str> = gorilla.operations.iter().map(|o| o.key.as_str()).collect();
    assert_eq!(
        found,
        [
            "GET /seeds/{word} [word=popular|new]",
            "GET /seeds/{id} [id=[0-9]+]",
            "GET /offers [www.a.example]",
            "GET /offers [www.b.example]",
        ]
    );
    let looks: Vec<u32> = gorilla.needs_look.iter().map(|n| n.line).collect();
    assert_eq!(looks, [15], "{:?}", gorilla.needs_look);

    let plain = read(&[
        ("go.mod", "module seeds.test/shop\n\ngo 1.22\n"),
        (
            "main.go",
            r#"package main

import "net/http"

func answer(w http.ResponseWriter, r *http.Request) { w.WriteHeader(204) }

func main() {
	inner := http.NewServeMux()
	inner.HandleFunc("GET /baskets", answer)
	http.HandleFunc("GET www.a.example/offers", answer)
	http.HandleFunc("GET www.b.example/offers", answer)
	http.Handle("www.c.example/", inner)
	http.ListenAndServe(":80", nil)
}
"#,
        ),
    ]);
    let found: Vec<&str> = plain.operations.iter().map(|o| o.key.as_str()).collect();
    assert_eq!(
        found,
        [
            "GET /baskets [www.c.example]",
            "GET /offers [www.a.example]",
            "GET /offers [www.b.example]",
        ]
    );
}

#[test]
fn an_endless_loop_ends_and_is_pointed_at() {
    let api = service(
        r#"func main() {
	app := fiber.New()
	for i := 0; i < 10; {
		app.Get("/turn", ok)
	}
	app.Get("/after", ok)
	for {
		app.Get("/again", ok)
	}
}
"#,
    );
    assert_eq!(keys(&api), ["GET /after", "GET /again", "GET /turn"]);
    let found = looks(&api);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("9 ") && found[0].contains("turns of a loop"));
    assert!(api.truncated);
}

#[test]
fn recursion_that_adds_routes_ends_and_is_pointed_at() {
    let api = service(
        r#"func grow(app *fiber.App, path string) {
	app.Get(path, ok)
	grow(app, path+"/more")
}

func main() {
	app := fiber.New()
	grow(app, "/a")
}
"#,
    );
    assert_eq!(keys(&api), ["GET /a", "GET /a/more"]);
    let found = looks(&api);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("9 ") && found[0].contains("calls itself"));
}

#[test]
fn loops_and_recursion_in_a_handler_end_without_a_remark() {
    let api = service(
        r#"func deep(n int) int { return deep(n + 1) }

func busy(c *fiber.Ctx) error {
	for i := 0; i < 10; {
		c.Set("X-Turn", "again")
	}
	return c.JSON(fiber.Map{"depth": deep(1)})
}

func main() {
	app := fiber.New()
	app.Get("/busy", busy)
}
"#,
    );
    let get = op(&api, "get", "/busy");
    let answer = body(&api, &get["responses"]["200"]);
    assert_eq!(answer["properties"]["depth"]["type"], "integer");
    assert!(api.needs_look.is_empty(), "{:?}", api.needs_look);
    assert!(!api.truncated);
}

#[test]
fn values_that_keep_growing_are_given_up() {
    let api = service(
        r#"func main() {
	app := fiber.New()
	path := "/a"
	rows := []string{"/b"}
	for i := 0; i < 500; i++ {
		path = path + path
		rows = append(rows, rows...)
	}
	app.Get(path, ok)
	app.Get("/end", ok)
}
"#,
    );
    assert_eq!(keys(&api), ["GET /end"]);
    let found = looks(&api);
    assert!(
        found.iter().any(|f| f.contains("size of a list")),
        "{found:?}"
    );
    assert!(found.iter().any(|f| f.starts_with("15 ")), "{found:?}");
}

#[test]
fn a_very_deep_chain_of_calls_is_pointed_at() {
    let mut code = String::new();
    for i in 0..60 {
        let next = i + 1;
        code.push_str(&format!(
            "func step{i}(app *fiber.App) {{ step{next}(app) }}\n"
        ));
    }
    code.push_str("func step60(app *fiber.App) { app.Get(\"/deep\", ok) }\n");
    code.push_str("func main() { step0(fiber.New()) }\n");
    let api = service(&code);
    assert_eq!(keys(&api), ["GET /deep"]);
    let found = looks(&api);
    assert!(
        found.iter().any(|f| f.contains("depth of calls")),
        "{found:?}"
    );
}

#[test]
fn a_colon_in_a_path_can_be_text() {
    let api = read(&[(
        "main.go",
        r#"package main

import (
	"net/http"

	"github.com/gin-gonic/gin"
	"github.com/go-chi/chi/v5"
	"github.com/gofiber/fiber/v2"
)

func done(w http.ResponseWriter, r *http.Request) { w.WriteHeader(204) }

func main() {
	mux := http.NewServeMux()
	mux.HandleFunc("POST /lamps:batch", done)
	c := chi.NewRouter()
	c.Post("/chairs/{id:[0-9]+}:fold", done)
	app := fiber.New()
	app.Get("/resource\\:verb", func(c *fiber.Ctx) error { return c.SendStatus(204) })
	r := gin.New()
	r.GET("/users/:id", func(c *gin.Context) { c.Status(204) })
}
"#,
    )]);
    assert_eq!(
        keys(&api),
        [
            "GET /resource:verb",
            "GET /users/{id}",
            "POST /chairs/{id}:fold",
            "POST /lamps:batch",
        ]
    );
}

/// Media types of an answer.
fn mimes(op: &Value, status: &str) -> Vec<String> {
    let content = op["responses"][status]["content"].as_object();
    content
        .map(|c| c.keys().cloned().collect())
        .unwrap_or_default()
}

fn names(op: &Value) -> Vec<String> {
    let list = op["parameters"].as_array().cloned().unwrap_or_default();
    list.iter()
        .map(|p| {
            format!(
                "{} {}",
                p["in"].as_str().unwrap(),
                p["name"].as_str().unwrap()
            )
        })
        .collect()
}

#[test]
fn fiber_files_forms_and_redirects() {
    let api = read(&[(
        "main.go",
        r#"package main

import (
	"github.com/gofiber/fiber/v3"
	"github.com/gofiber/fiber/v3/middleware/static"
)

type Kite struct {
	Colour string   `json:"colour" form:"colour"`
	Tails  []string `json:"tails"`
}

func fly(c fiber.Ctx) error {
	height := fiber.Query[int](c, "height")
	if height > 100 {
		return fiber.NewError(fiber.StatusConflict, "too high")
	}
	return c.JSON(Kite{Colour: fiber.Params[string](c, "colour")})
}

func store(c fiber.Ctx) error {
	if _, err := c.FormFile("drawing"); err != nil {
		return c.SendStatus(400)
	}
	c.FormValue("title")
	return c.Redirect().Status(303).To("/kites")
}

func plan(c fiber.Ctx) error { return c.SendFile("plans/kite.pdf") }

func main() {
	app := fiber.New()
	app.Use("/drawings", static.New("public"))
	app.Get("/kites/:colour", fly)
	app.Post("/kites", store)
	app.Get("/plan", plan)
	app.Listen(":3000")
}
"#,
    )]);
    assert_eq!(
        keys(&api),
        [
            "GET /drawings/{wildcard}",
            "GET /kites/{colour}",
            "GET /plan",
            "POST /kites"
        ]
    );
    let fly = op(&api, "get", "/kites/{colour}");
    assert_eq!(names(fly), ["path colour", "query height"]);
    assert_eq!(fly["parameters"][1]["schema"]["type"], "integer");
    assert!(fly["responses"]["409"].is_object());
    // Go writes null for a list that was never made.
    assert_eq!(
        body(&api, &fly["responses"]["200"])["properties"]["tails"]["nullable"],
        true
    );
    let store = op(&api, "post", "/kites");
    let form = &store["requestBody"]["content"]["multipart/form-data"]["schema"]["properties"];
    assert_eq!(form["drawing"]["format"], "binary");
    assert_eq!(form["title"]["type"], "string");
    assert!(store["responses"]["303"].is_object());
    assert_eq!(mimes(op(&api, "get", "/plan"), "200"), ["application/pdf"]);
    assert!(api.needs_look.is_empty(), "{:?}", api.needs_look);
}

#[test]
fn echo_binders_and_errors() {
    let api = read(&[(
        "main.go",
        r#"package main

import (
	"net/http"

	"github.com/labstack/echo/v4"
)

type Drum struct {
	ID   int    `param:"id" json:"-"`
	Skin string `json:"skin"`
	Loud bool   `query:"loud" json:"-"`
}

func list(c echo.Context) error {
	var page int
	var marks []string
	err := echo.QueryParamsBinder(c).MustInt("page", &page).Strings("mark", &marks).BindError()
	if err != nil {
		return echo.NewHTTPError(http.StatusUnprocessableEntity, "page")
	}
	return c.JSON(200, []Drum{})
}

func change(c echo.Context) error {
	drum := new(Drum)
	if err := c.Bind(drum); err != nil {
		return err
	}
	return c.JSON(http.StatusOK, drum)
}

func main() {
	e := echo.New()
	g := e.Group("/drums")
	g.GET("", list)
	g.PUT("/:id", change)
	e.Static("/sounds", "sounds")
	e.Start(":80")
}
"#,
    )]);
    assert_eq!(
        keys(&api),
        ["GET /drums", "GET /sounds/{wildcard}", "PUT /drums/{id}"]
    );
    let list = op(&api, "get", "/drums");
    assert_eq!(names(list), ["query page", "query mark"]);
    assert_eq!(list["parameters"][0]["required"], true);
    assert_eq!(list["parameters"][1]["schema"]["type"], "array");
    assert!(list["responses"]["422"].is_object());
    let change = op(&api, "put", "/drums/{id}");
    // A query is only bound for methods without a body.
    assert_eq!(names(change), ["path id"]);
    assert!(change["responses"]["400"].is_object());
}

#[test]
fn chi_render_and_stock_middleware() {
    let api = read(&[(
        "main.go",
        r#"package main

import (
	"net/http"

	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
	"github.com/go-chi/render"
)

type Lens struct {
	Focus int `json:"focus"`
}

type lensBody struct {
	*Lens
	Note string `json:"note"`
}

func (b *lensBody) Bind(r *http.Request) error { return nil }

type failure struct {
	Code int    `json:"-"`
	Text string `json:"text"`
}

func (f *failure) Render(w http.ResponseWriter, r *http.Request) error {
	render.Status(r, f.Code)
	return nil
}

func grind(w http.ResponseWriter, r *http.Request) {
	in := &lensBody{}
	if err := render.Bind(r, in); err != nil {
		render.Render(w, r, &failure{Code: 422, Text: err.Error()})
		return
	}
	render.Status(r, http.StatusCreated)
	render.JSON(w, r, in.Lens)
}

func main() {
	r := chi.NewRouter()
	r.Use(middleware.RequestID)
	r.Post("/lenses", grind)
	r.Query("/lenses", func(w http.ResponseWriter, r *http.Request) {
		render.PlainText(w, r, r.URL.Query().Get("kind"))
	})
	http.ListenAndServe(":80", r)
}
"#,
    )]);
    assert_eq!(keys(&api), ["POST /lenses", "QUERY /lenses"]);
    let grind = op(&api, "post", "/lenses");
    assert_eq!(names(grind), Vec::<String>::new());
    let sent = body(&api, &grind["requestBody"]);
    assert!(sent["properties"]["focus"].is_object() && sent["properties"]["note"].is_object());
    let made = body(&api, &grind["responses"]["201"]);
    assert_eq!(made["properties"]["focus"]["type"], "integer");
    assert!(body(&api, &grind["responses"]["422"])["properties"]["text"].is_object());
}

#[test]
fn gin_binding_answers_and_a_path_with_a_default() {
    let api = read(&[(
        "main.go",
        r#"package main

import (
	"os"

	"github.com/gin-gonic/gin"
)

type Rope struct {
	Metres int `json:"metres" binding:"required"`
}

func cut(c *gin.Context) {
	var rope Rope
	if err := c.BindJSON(&rope); err != nil {
		return
	}
	c.JSON(202, rope)
}

func main() {
	r := gin.Default()
	where := os.Getenv("ROPE_PATH")
	if where == "" {
		where = "/ropes"
	}
	r.POST(where, cut)
	r.StaticFile("/logo", "./logo.png")
	r.Run()
}
"#,
    )]);
    // Gin registers both for a file.
    assert_eq!(keys(&api), ["GET /logo", "HEAD /logo", "POST /ropes"]);
    let cut = op(&api, "post", "/ropes");
    assert!(cut["responses"]["400"].is_object() && cut["responses"]["202"].is_object());
    assert!(
        cut["x-otto-notes"].to_string().contains("another path"),
        "{cut}"
    );
    assert_eq!(mimes(op(&api, "get", "/logo"), "200"), ["image/png"]);
    assert!(api.needs_look.is_empty(), "{:?}", api.needs_look);
}

#[test]
fn mux_headers_and_a_wrapped_server() {
    let api = read(&[(
        "main.go",
        r#"package main

import (
	"net/http"

	"github.com/gorilla/mux"
)

func guard(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if _, _, ok := r.BasicAuth(); !ok {
			http.Error(w, "who?", http.StatusUnauthorized)
			return
		}
		next.ServeHTTP(w, r)
	})
}

func done(w http.ResponseWriter, r *http.Request) { w.WriteHeader(http.StatusNoContent) }

func main() {
	r := mux.NewRouter()
	r.HandleFunc("/bells", done).Methods("POST").Headers("X-Tower", "")
	r.PathPrefix("/chimes/").Handler(http.StripPrefix("/chimes/", http.FileServer(http.Dir("c"))))
	http.ListenAndServe(":80", guard(r))
}
"#,
    )]);
    let bells = op(&api, "post", "/bells");
    assert_eq!(names(bells), ["header X-Tower"]);
    assert_eq!(bells["parameters"][0]["required"], true);
    // Every route is behind what the server was started with.
    assert!(bells["responses"]["401"].is_object());
    assert!(!bells["security"].as_array().unwrap().is_empty());
    assert_eq!(keys(&api).len(), 2, "{:?}", keys(&api));
}

#[test]
fn restful_media_types_and_forms() {
    let api = read(&[(
        "main.go",
        r#"package main

import (
	"net/http"
	"os"

	restful "github.com/emicklei/go-restful/v3"
)

type Seed struct {
	Kind string `json:"kind" xml:"kind"`
}

func sow(req *restful.Request, resp *restful.Response) {
	seed := new(Seed)
	if err := req.ReadEntity(seed); err != nil {
		resp.WriteErrorString(http.StatusBadRequest, "no seed")
		return
	}
	resp.WriteEntity(seed)
}

func water(req *restful.Request, resp *restful.Response) {
	req.BodyParameter("litres")
	resp.WriteHeader(http.StatusAccepted)
}

func main() {
	ws := new(restful.WebService)
	ws.Path("/seeds").Consumes(restful.MIME_JSON).Produces(restful.MIME_JSON, restful.MIME_XML)
	ws.Route(ws.PUT("/{seed}").To(sow))
	ws.Route(ws.POST("/water").Consumes("application/x-www-form-urlencoded").To(water).
		Param(ws.FormParameter("litres", "how much").DataType("integer").Required(true)))
	ws.Route(ws.POST(os.Getenv("SEED_HOOK")).To(water))
	restful.Add(ws)
	http.ListenAndServe(":80", nil)
}
"#,
    )]);
    assert_eq!(keys(&api), ["POST /seeds/water", "PUT /seeds/{seed}"]);
    let sow = op(&api, "put", "/seeds/{seed}");
    assert_eq!(mimes(sow, "200"), ["application/json", "application/xml"]);
    assert_eq!(sow["requestBody"]["content"].as_object().unwrap().len(), 1);
    let water = op(&api, "post", "/seeds/water");
    let form = &water["requestBody"]["content"]["application/x-www-form-urlencoded"]["schema"];
    assert_eq!(form["properties"]["litres"]["type"], "integer");
    assert_eq!(form["required"][0], "litres");
    assert_eq!(looks(&api).len(), 1, "{:?}", looks(&api));
}

#[test]
fn huma_groups_changes_and_schemes() {
    let api = read(&[(
        "main.go",
        r#"package main

import (
	"context"
	"net/http"

	"github.com/danielgtaylor/huma/v2"
	"github.com/danielgtaylor/huma/v2/adapters/humago"
)

type Map struct {
	Scale int      `json:"scale"`
	Towns []string `json:"towns,omitempty"`
}

type mapOut struct {
	Status int
	Body   Map
}

type scanIn struct {
	RawBody huma.MultipartFormFiles[struct {
		Page  huma.FormFile `form:"page" required:"true"`
		Notes string        `form:"notes" required:"false"`
	}]
}

func draw(ctx context.Context, in *struct{ Body Map }) (*mapOut, error) {
	return &mapOut{Status: 201, Body: in.Body}, nil
}

func look(ctx context.Context, in *struct{}) (*struct{ Body []Map }, error) { return nil, nil }

func scan(ctx context.Context, in *scanIn) (*struct{}, error) { return nil, nil }

func main() {
	mux := http.NewServeMux()
	config := huma.DefaultConfig("Maps", "1")
	config.Components.SecuritySchemes = map[string]*huma.SecurityScheme{
		"key": {Type: "apiKey", In: "header", Name: "X-Map-Key"},
	}
	api := humago.New(mux, config)
	both := huma.NewGroup(api, "/old", "/new")
	both.UseSimpleModifier(func(op *huma.Operation) { op.Tags = []string{"maps"} })
	huma.Get(both, "/maps", look)
	huma.Post(api, "/maps", draw, func(op *huma.Operation) {
		op.Security = []map[string][]string{{"key": {}}}
		op.Errors = []int{409}
	})
	huma.Post(api, "/scans", scan)
	http.ListenAndServe(":80", mux)
}
"#,
    )]);
    assert_eq!(
        keys(&api),
        [
            "GET /new/maps",
            "GET /old/maps",
            "POST /maps",
            "POST /scans"
        ]
    );
    let look = op(&api, "get", "/old/maps");
    assert_eq!(look["tags"][0], "maps");
    assert_eq!(body(&api, &look["responses"]["200"])["nullable"], true);
    assert!(look["responses"]["default"].is_object());
    let draw = op(&api, "post", "/maps");
    let map = body(&api, &draw["responses"]["201"]);
    assert_eq!(map["properties"]["$schema"]["format"], "uri");
    assert_eq!(map["properties"]["towns"]["nullable"], true);
    let codes: Vec<&String> = draw["responses"].as_object().unwrap().keys().collect();
    assert_eq!(codes, ["201", "409", "422", "500"]);
    assert_eq!(draw["security"].as_array().unwrap().len(), 1);
    let scan = &op(&api, "post", "/scans")["requestBody"]["content"]["multipart/form-data"];
    assert_eq!(scan["schema"]["properties"]["page"]["format"], "binary");
    assert_eq!(scan["schema"]["required"], serde_json::json!(["page"]));
}

#[test]
fn iris_controllers_and_problems() {
    let api = read(&[(
        "main.go",
        r#"package main

import (
	"github.com/kataras/iris/v12"
	"github.com/kataras/iris/v12/mvc"
)

type Boat struct {
	Oars int `json:"oars"`
}

type BoatController struct{}

func (c *BoatController) Get() []Boat { return nil }

func (c *BoatController) GetBy(id int64) (Boat, int) { return Boat{}, 203 }

func (c *BoatController) PostRowHome(b Boat) mvc.Result {
	return mvc.Response{Code: 201, Object: b}
}

func (c *BoatController) BeforeActivation(b mvc.BeforeActivation) {
	b.Handle("PUT", "/sink/{name:string}", "Sink")
}

func (c *BoatController) Sink(name string) string { return name }

func leak(ctx iris.Context) {
	ctx.StopWithProblem(iris.StatusConflict, iris.NewProblem().Title("Leak").Detail("a hole"))
}

func main() {
	app := iris.New()
	app.Get("/leaks/{n:int min(1) max(9)}", leak)
	mvc.New(app.Party("/boats")).Handle(new(BoatController))
	app.Listen(":80")
}
"#,
    )]);
    assert_eq!(
        keys(&api),
        [
            "GET /boats",
            "GET /boats/{param1}",
            "GET /leaks/{n}",
            "POST /boats/row/home",
            "PUT /boats/sink/{name}"
        ]
    );
    let one = op(&api, "get", "/boats/{param1}");
    assert_eq!(one["parameters"][0]["schema"]["type"], "integer");
    assert!(body(&api, &one["responses"]["203"])["properties"]["oars"].is_object());
    let post = op(&api, "post", "/boats/row/home");
    assert!(body(&api, &post["requestBody"])["properties"]["oars"].is_object());
    assert!(body(&api, &post["responses"]["201"])["properties"]["oars"].is_object());
    assert_eq!(
        mimes(op(&api, "put", "/boats/sink/{name}"), "200"),
        ["text/plain"]
    );
    let leak = op(&api, "get", "/leaks/{n}");
    let problem = &leak["responses"]["409"]["content"]["application/problem+json"]["schema"];
    assert!(problem["properties"]["title"].is_object(), "{leak}");
}

#[test]
fn hertz_names_and_beego_paths() {
    let api = read(&[
        (
            "bee/bee.go",
            r#"package bee

import "github.com/beego/beego/v2/server/web"

type NestController struct{ web.Controller }

func (c *NestController) Get() { c.Abort("401") }

func Routes() {
	web.Router("/nests/:nest:int", &NestController{})
	web.Router("/twigs/?:twig", &NestController{})
}
"#,
        ),
        (
            "fast/fast.go",
            r#"package fast

import (
	"context"

	"github.com/cloudwego/hertz/pkg/app"
	"github.com/cloudwego/hertz/pkg/app/server"
)

func Run() {
	h := server.Default()
	h.GETEX("/version", func(ctx context.Context, c *app.RequestContext) {
		c.String(200, "1")
	}, "version")
	h.Spin()
}
"#,
        ),
    ]);
    let all = keys(&api);
    for path in [
        "GET /version",
        "GET /nests/{nest}",
        "GET /twigs/",
        "GET /twigs/{twig}",
    ] {
        assert!(all.iter().any(|k| k == path), "{path} in {all:?}");
    }
    let nest = op(&api, "get", "/nests/{nest}");
    assert_eq!(mimes(nest, "401"), ["text/html"]);
}

#[test]
fn a_server_that_tells_addresses_apart_itself() {
    let api = read(&[(
        "main.go",
        r#"package main

import (
	"encoding/json"
	"net/http"
	"strings"

	"golang.org/x/net/http2"
	"golang.org/x/net/http2/h2c"
)

const alive = "/alive"

type pulse struct {
	Beats int `json:"beats"`
}

func main() {
	server := &http.Server{Handler: h2c.NewHandler(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if strings.HasPrefix(r.URL.Path, "/levels/") {
			w.WriteHeader(http.StatusAccepted)
			return
		}
		switch r.URL.Path {
		case alive:
			w.Header().Set("Content-Type", "application/json")
			json.NewEncoder(w).Encode(pulse{Beats: 60})
		case "/gone":
			w.WriteHeader(http.StatusGone)
		}
	}), &http2.Server{})}
	server.ListenAndServe()
}
"#,
    )]);
    let all = keys(&api);
    for path in ["GET /alive", "GET /gone", "GET /levels/{wildcard}"] {
        assert!(all.iter().any(|k| k == path), "{path} in {all:?}");
    }
    let answers = |path: &str| -> Vec<String> {
        let op = op(&api, "get", path);
        op["responses"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    };
    assert_eq!(answers("/alive"), ["200"]);
    assert_eq!(answers("/gone"), ["410"]);
    assert_eq!(answers("/levels/{wildcard}"), ["202"]);
    let alive = op(&api, "get", "/alive");
    assert!(body(&api, &alive["responses"]["200"])["properties"]["beats"].is_object());
}

#[test]
fn a_chain_of_steps_is_no_recursion_that_adds_routes() {
    let api = service(
        r#"type step struct{ next *step }

func (s *step) Handle(order string) error {
	if s.next != nil {
		return s.next.Handle(order)
	}
	return nil
}

func main() {
	app := fiber.New()
	app.Get("/steps", ok)
	app.Listen(":80")
}
"#,
    );
    assert_eq!(keys(&api), ["GET /steps"]);
    assert!(api.needs_look.is_empty(), "{:?}", api.needs_look);
}

#[test]
fn a_library_that_takes_many_steps_does_not_hide_the_routes_after_it() {
    let library = r#"package knobs

func Turn(v any) any { return turn1(v) }

func turn1(v any) any {
	if s, ok := v.(string); ok {
		return turn2(s)
	}
	a := turn2(v)
	b := turn2(a)
	if a == b {
		return turn2(b)
	}
	return a
}

func turn2(v any) any {
	if s, ok := v.(string); ok {
		return turn3(s)
	}
	a := turn3(v)
	b := turn3(a)
	if a == b {
		return turn3(b)
	}
	return a
}

func turn3(v any) any {
	if s, ok := v.(string); ok {
		return turn4(s)
	}
	a := turn4(v)
	b := turn4(a)
	if a == b {
		return turn4(b)
	}
	return a
}

func turn4(v any) any {
	if s, ok := v.(string); ok {
		return turn5(s)
	}
	a := turn5(v)
	b := turn5(a)
	if a == b {
		return turn5(b)
	}
	return a
}

func turn5(v any) any {
	if s, ok := v.(string); ok {
		return turn6(s)
	}
	a := turn6(v)
	b := turn6(a)
	if a == b {
		return turn6(b)
	}
	return a
}

func turn6(v any) any {
	if s, ok := v.(string); ok {
		return turn7(s)
	}
	a := turn7(v)
	b := turn7(a)
	if a == b {
		return turn7(b)
	}
	return a
}

func turn7(v any) any {
	if s, ok := v.(string); ok {
		return turn8(s)
	}
	a := turn8(v)
	b := turn8(a)
	if a == b {
		return turn8(b)
	}
	return a
}

func turn8(v any) any {
	if s, ok := v.(string); ok {
		return turn9(s)
	}
	a := turn9(v)
	b := turn9(a)
	if a == b {
		return turn9(b)
	}
	return a
}

func turn9(v any) any {
	if s, ok := v.(string); ok {
		return turn10(s)
	}
	a := turn10(v)
	b := turn10(a)
	if a == b {
		return turn10(b)
	}
	return a
}

func turn10(v any) any {
	if s, ok := v.(string); ok {
		return turn11(s)
	}
	a := turn11(v)
	b := turn11(a)
	if a == b {
		return turn11(b)
	}
	return a
}

func turn11(v any) any {
	if s, ok := v.(string); ok {
		return turn12(s)
	}
	a := turn12(v)
	b := turn12(a)
	if a == b {
		return turn12(b)
	}
	return a
}

func turn12(v any) any {
	if s, ok := v.(string); ok {
		return turn13(s)
	}
	a := turn13(v)
	b := turn13(a)
	if a == b {
		return turn13(b)
	}
	return a
}

func turn13(v any) any {
	if s, ok := v.(string); ok {
		return turn14(s)
	}
	a := turn14(v)
	b := turn14(a)
	if a == b {
		return turn14(b)
	}
	return a
}

func turn14(v any) any { return v }
"#;
    let main = r#"package main

import (
	"example.test/knobs"
	"github.com/gofiber/fiber/v2"
)

func ok(c *fiber.Ctx) error { return c.SendString("ok") }

func main() {
	app := fiber.New()
	app.Get("/before", ok)
	size := knobs.Turn(readSize())
	depth := knobs.Turn(size)
	_ = depth
	app.Get("/after", ok)
	app.Listen(":80")
}

func readSize() any { return nil }
"#;
    let api = read(&[
        ("vendor/example.test/knobs/knobs.go", library),
        ("main.go", main),
    ]);
    assert_eq!(keys(&api), ["GET /after", "GET /before"]);
    assert!(api.needs_look.is_empty(), "{:?}", api.needs_look);
}

#[test]
fn a_status_that_may_be_one_of_several_is_kept_once() {
    let api = read(&[(
        "main.go",
        r#"package main

import "net/http"

func crate(w http.ResponseWriter, r *http.Request) {
	count := 0
	status := http.StatusOK
	if r.Header.Get("X-New") != "" {
		status = http.StatusCreated
	}
	w.WriteHeader(status)
	if r.Header.Get("X-Step") == "0" {
		count++
	}
	if r.Header.Get("X-Step") == "1" {
		count++
	}
	if r.Header.Get("X-Step") == "2" {
		count++
	}
	if r.Header.Get("X-Step") == "3" {
		count++
	}
	if r.Header.Get("X-Step") == "4" {
		count++
	}
	if r.Header.Get("X-Step") == "5" {
		count++
	}
	if r.Header.Get("X-Step") == "6" {
		count++
	}
	if r.Header.Get("X-Step") == "7" {
		count++
	}
	if r.Header.Get("X-Step") == "8" {
		count++
	}
	if r.Header.Get("X-Step") == "9" {
		count++
	}
	if r.Header.Get("X-Step") == "10" {
		count++
	}
	if r.Header.Get("X-Step") == "11" {
		count++
	}
	if r.Header.Get("X-Step") == "12" {
		count++
	}
	if r.Header.Get("X-Step") == "13" {
		count++
	}
	if r.Header.Get("X-Step") == "14" {
		count++
	}
	if r.Header.Get("X-Step") == "15" {
		count++
	}
	if r.Header.Get("X-Step") == "16" {
		count++
	}
	if r.Header.Get("X-Step") == "17" {
		count++
	}
	if r.Header.Get("X-Step") == "18" {
		count++
	}
	if r.Header.Get("X-Step") == "19" {
		count++
	}
	if r.Header.Get("X-Step") == "20" {
		count++
	}
	if r.Header.Get("X-Step") == "21" {
		count++
	}
	if r.Header.Get("X-Step") == "22" {
		count++
	}
	if r.Header.Get("X-Step") == "23" {
		count++
	}
	if r.Header.Get("X-Step") == "24" {
		count++
	}
	if r.Header.Get("X-Step") == "25" {
		count++
	}
	if r.Header.Get("X-Step") == "26" {
		count++
	}
	if r.Header.Get("X-Step") == "27" {
		count++
	}
	if r.Header.Get("X-Step") == "28" {
		count++
	}
	if r.Header.Get("X-Step") == "29" {
		count++
	}
	if r.Header.Get("X-Step") == "30" {
		count++
	}
	if r.Header.Get("X-Step") == "31" {
		count++
	}
	if r.Header.Get("X-Step") == "32" {
		count++
	}
	if r.Header.Get("X-Step") == "33" {
		count++
	}
	if r.Header.Get("X-Step") == "34" {
		count++
	}
	if r.Header.Get("X-Step") == "35" {
		count++
	}
	if r.Header.Get("X-Step") == "36" {
		count++
	}
	if r.Header.Get("X-Step") == "37" {
		count++
	}
	if r.Header.Get("X-Step") == "38" {
		count++
	}
	if r.Header.Get("X-Step") == "39" {
		count++
	}
	w.Write([]byte("packed"))
}

func main() {
	http.HandleFunc("POST /crates", crate)
	http.ListenAndServe(":80", nil)
}
"#,
    )]);
    let op = op(&api, "post", "/crates");
    let answers: Vec<&String> = op["responses"].as_object().unwrap().keys().collect();
    assert_eq!(answers, ["200", "201"]);
}
