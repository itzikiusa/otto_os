//! Ways services add their routes: through helpers of their own, step by step
//! or from what other parts hand over.

use super::tests::{keys, looks, read};

/// Read the files and compare the routes, with nothing left to look at.
fn routes(files: &[(&str, &str)], expected: &[&str]) {
    let api = read(files);
    assert_eq!(keys(&api), expected, "{:?}", looks(&api));
    assert_eq!(looks(&api), Vec::<String>::new());
}

#[test]
fn a_router_of_its_own_that_remembers_its_prefix() {
    let web = r#"package web

import (
	"net/http"
	"strings"

	"github.com/go-chi/chi/v5"
)

type Router struct {
	mux    *chi.Mux
	prefix string
	checks []func(http.Handler) http.Handler
}

func New() *Router { return &Router{mux: chi.NewRouter()} }

func (r *Router) Group(pattern string, fn func(), checks ...func(http.Handler) http.Handler) {
	before := r.prefix
	kept := r.checks
	r.prefix += pattern
	r.checks = append(r.checks, checks...)
	fn()
	r.prefix = before
	r.checks = kept
}

func (r *Router) full(pattern string) string {
	path := r.prefix + pattern
	if !strings.HasPrefix(path, "/") {
		path = "/" + path
	}
	if path == "/" {
		return path
	}
	return strings.TrimSuffix(path, "/")
}

func (r *Router) Methods(methods, pattern string, h http.HandlerFunc) {
	full := r.full(pattern)
	if strings.Contains(methods, ",") {
		for method := range strings.SplitSeq(methods, ",") {
			r.mux.With(r.checks...).Method(strings.TrimSpace(method), full, h)
		}
	} else {
		r.mux.With(r.checks...).Method(methods, full, h)
	}
}

func (r *Router) Get(pattern string, h http.HandlerFunc)  { r.Methods("GET", pattern, h) }
func (r *Router) Post(pattern string, h http.HandlerFunc) { r.Methods("POST", pattern, h) }

func (r *Router) Mount(pattern string, sub *Router) { r.mux.Mount(r.full(pattern), sub.mux) }

func (r *Router) Combo(pattern string) *Combo { return &Combo{r, pattern} }

func (r *Router) ServeHTTP(w http.ResponseWriter, req *http.Request) { r.mux.ServeHTTP(w, req) }

type Combo struct {
	r       *Router
	pattern string
}

func (c *Combo) Get(h http.HandlerFunc) *Combo {
	c.r.Get(c.pattern, h)
	return c
}

func (c *Combo) Post(h http.HandlerFunc) *Combo {
	c.r.Post(c.pattern, h)
	return c
}
"#;
    let main = r#"package main

import (
	"net/http"

	"example.test/shelf/web"
)

type Config struct{ Loans bool }

var config Config

func list(w http.ResponseWriter, r *http.Request) { w.WriteHeader(http.StatusNoContent) }

func api() *web.Router {
	m := web.New()
	readers := func() {
		m.Get("", list)
		m.Get("/{id}", list)
	}
	m.Group("/books", func() {
		m.Get("", list)
		m.Group("/{book}", func() {
			m.Get("", list)
			m.Combo("/notes").Get(list).Post(list)
		})
		m.Methods("PUT, DELETE", "/all", list)
	})
	if config.Loans {
		m.Group("/loans", func() { m.Get("", list) })
	}
	m.Group("/readers", readers)
	m.Post("/sync", list)
	return m
}

func main() {
	root := web.New()
	root.Mount("/api/v1", api())
	root.Get("/", list)
	http.ListenAndServe(":80", root)
}
"#;
    routes(
        &[("web/web.go", web), ("main.go", main)],
        &[
            "DELETE /api/v1/books/all",
            "GET /",
            "GET /api/v1/books",
            "GET /api/v1/books/{book}",
            "GET /api/v1/books/{book}/notes",
            "GET /api/v1/loans",
            "GET /api/v1/readers",
            "GET /api/v1/readers/{id}",
            "POST /api/v1/books/{book}/notes",
            "POST /api/v1/sync",
            "PUT /api/v1/books/all",
        ],
    );
}

#[test]
fn a_server_filled_step_by_step() {
    let main = r#"package main

import "github.com/gofiber/fiber/v2"

type Module interface{ Routes(r fiber.Router) }

type Books struct{}

func (Books) Routes(r fiber.Router) { r.Get("/books", none) }

type Loans struct{ base string }

func (l *Loans) Routes(r fiber.Router) {
	g := r.Group(l.base)
	g.Post("/", none)
}

type Server struct {
	app     *fiber.App
	api     fiber.Router
	modules []Module
}

func none(c *fiber.Ctx) error { return c.SendStatus(204) }

func (s *Server) add(m Module) { s.modules = append(s.modules, m) }

func (s *Server) setup() {
	s.app = fiber.New()
	s.api = s.app.Group("/api")
}

func (s *Server) routes() {
	for _, m := range s.modules {
		m.Routes(s.api)
	}
	s.api.Get("/health", none)
}

func main() {
	s := &Server{}
	s.setup()
	s.add(Books{})
	s.add(&Loans{base: "/loans"})
	s.routes()
	s.app.Listen(":80")
}
"#;
    routes(
        &[("main.go", main)],
        &["GET /api/books", "GET /api/health", "POST /api/loans/"],
    );
}

#[test]
fn parts_that_are_put_together_somewhere_else() {
    // Which modules there are is decided by a library that cannot be read.
    let main = r#"package main

import (
	"github.com/gin-gonic/gin"
	"go.uber.org/fx"
)

type Module interface{ Routes(r *gin.RouterGroup) }

type Books struct{}

func (Books) Routes(r *gin.RouterGroup) { r.GET("/books", none) }

type Loans struct{}

func (Loans) Routes(r *gin.RouterGroup) { r.GET("/loans", none) }

func none(c *gin.Context) { c.Status(204) }

func serve(modules []Module) {
	e := gin.New()
	api := e.Group("/api")
	for _, m := range modules {
		m.Routes(api)
	}
	e.Run()
}

func main() { fx.New(fx.Invoke(serve)).Run() }
"#;
    routes(&[("main.go", main)], &["GET /api/books", "GET /api/loans"]);
}

#[test]
fn iris_controllers_with_an_error_handler() {
    let main = r#"package main

import (
	"github.com/kataras/iris/v12"
	"github.com/kataras/iris/v12/mvc"
)

type Books struct{ Ctx iris.Context }

func (b Books) Get() (int, error)              { return 1, nil }
func (b Books) GetBy(id int) (int, error)      { return 1, nil }
func (b *Books) PostSearch() (int, error)      { return 1, nil }
func (b *Books) DeleteBy(id int) error         { return nil }
func (b *Books) GetLoansDetailBy(id int) error { return nil }

func newBooks() *Books { return &Books{} }

func failed(ctx iris.Context, err error) {}

var scope iris.Party

func v1(parent iris.Party) {
	v1 := parent.Party("/v1")
	scope = v1.Party("/")
	mvc.New(scope.Party("/books")).HandleError(failed).Handle(newBooks())
	mvc.New(scope.Party("/shelves/{shelf}/books")).Register(failed).Handle(new(Books))
}

func main() {
	app := iris.New()
	v1(app.Party("/api"))
	app.Listen(":80")
}
"#;
    routes(
        &[("main.go", main)],
        &[
            "DELETE /api/v1/books/{param1}",
            "DELETE /api/v1/shelves/{shelf}/books/{param1}",
            "GET /api/v1/books",
            "GET /api/v1/books/loans/detail/{param1}",
            "GET /api/v1/books/{param1}",
            "GET /api/v1/shelves/{shelf}/books",
            "GET /api/v1/shelves/{shelf}/books/loans/detail/{param1}",
            "GET /api/v1/shelves/{shelf}/books/{param1}",
            "POST /api/v1/books/search",
            "POST /api/v1/shelves/{shelf}/books/search",
        ],
    );
}

#[test]
fn huma_behind_an_interface_of_its_own() {
    let httpapi = r#"package httpapi

import (
	"context"
	"sync"

	"github.com/danielgtaylor/huma/v2"
	"github.com/gofiber/fiber/v3"
)

type Op struct {
	Method, Path, ID string
	Tags             []string
}

type adapter struct{ router fiber.Router }

func (a *adapter) Handle(op *huma.Operation, handler func(huma.Context)) {
	a.router.Add([]string{op.Method}, op.Path, func(c fiber.Ctx) error { return nil })
}

type API struct {
	huma huma.API
	mu   sync.Mutex
	ops  []Op
}

func New(app *fiber.App) *API {
	return &API{huma: huma.NewAPI(huma.DefaultConfig("Shelf", "1"), &adapter{router: app})}
}

func Register[I, O any](api *API, op Op, handler func(context.Context, *I) (*O, error)) {
	operation := api.prepare(op)
	huma.Register(api.huma, operation, func(ctx context.Context, in *I) (*O, error) {
		return handler(ctx, in)
	})
}

func (a *API) prepare(op Op) huma.Operation {
	a.mu.Lock()
	defer a.mu.Unlock()
	for _, other := range a.ops {
		if other.ID == op.ID {
			panic(op.ID)
		}
	}
	a.ops = append(a.ops, op)
	return huma.Operation{Method: op.Method, Path: op.Path, OperationID: op.ID, Tags: op.Tags}
}
"#;
    let main = r#"package main

import (
	"context"
	"net/http"

	"example.test/shelf/httpapi"
	"github.com/gofiber/fiber/v3"
)

type Book struct{ Body struct{ Title string } }

type Provider interface{ RegisterRoutes(api *httpapi.API) }

type Module struct{ title string }

func (m *Module) get(ctx context.Context, in *struct {
	ID int `path:"id"`
}) (*Book, error) {
	return &Book{}, nil
}

func (m *Module) RegisterRoutes(api *httpapi.API) {
	m.books(api)
}

func (m *Module) books(api *httpapi.API) {
	httpapi.Register(api, httpapi.Op{Method: http.MethodGet, Path: "/api/v1/books/{id}", ID: "getBook"}, m.get)
	httpapi.Register(api, httpapi.Op{Method: http.MethodDelete, Path: "/api/v1/books/{id}", ID: "deleteBook"}, m.get)
}

type App struct {
	fiber   *fiber.App
	http    *httpapi.API
	modules []any
}

func (a *App) setup() {
	a.http = httpapi.New(a.fiber)
	httpapi.Register(a.http, httpapi.Op{Method: http.MethodGet, Path: "/healthz", ID: "health"},
		func(context.Context, *struct{}) (*Book, error) { return nil, nil })
	for _, m := range a.modules {
		if provider, ok := m.(Provider); ok {
			provider.RegisterRoutes(a.http)
		}
	}
}

func main() {
	a := &App{fiber: fiber.New(), modules: loaded()}
	a.setup()
	a.fiber.Listen(":80")
}
"#;
    let api = read(&[("httpapi/api.go", httpapi), ("main.go", main)]);
    let found = keys(&api);
    for route in [
        "DELETE /api/v1/books/{id}",
        "GET /api/v1/books/{id}",
        "GET /healthz",
    ] {
        assert!(
            found.iter().any(|k| k == route),
            "{found:?} {:?}",
            looks(&api)
        );
    }
    assert_eq!(found.len(), 3, "{found:?}");
}

#[test]
fn huma_routes_for_every_kind_in_a_table() {
    let resource = r#"package resource

import (
	"context"
	"net/http"
	"strings"

	"github.com/danielgtaylor/huma/v2"
)

type Config struct {
	Kind, PluralKind, Base string
	Tagged                 bool
}

type list[T any] struct{ Body []T }

func Register[T any](api huma.API, cfg Config, fresh func() T) {
	plural := cfg.PluralKind
	if plural == "" {
		plural = strings.ToLower(cfg.Kind) + "s"
	}
	path := strings.TrimRight(cfg.Base, "/") + "/" + plural
	listing := huma.Operation{OperationID: "list-" + plural, Method: http.MethodGet, Path: path}
	huma.Register(api, listing, func(ctx context.Context, in *struct{}) (*list[T], error) { return nil, nil })
	if cfg.Tagged {
		huma.Register(api, huma.Operation{Method: http.MethodGet, Path: path + "/tags"},
			func(ctx context.Context, in *struct{}) (*list[string], error) { return nil, nil })
	}
}
"#;
    // Nothing in this package has to do with the web.
    let catalog = r#"package catalog

import "strings"

type Descriptor struct {
	Kind   string
	Tagged bool
}

type Registry struct{ known map[string]Descriptor }

var Default = NewRegistry()

func NewRegistry() *Registry { return &Registry{known: make(map[string]Descriptor)} }

func (r *Registry) Add(d Descriptor) error {
	key := strings.ToLower(d.Kind)
	if _, twice := r.known[key]; twice {
		return errTwice
	}
	r.known[key] = d
	return nil
}

func add[T, S any](d Descriptor) {
	if err := Default.Add(d); err != nil {
		panic(err)
	}
}

func (r *Registry) All() []Descriptor {
	out := make([]Descriptor, 0, len(r.known))
	for _, d := range r.known {
		out = append(out, d)
	}
	return out
}

func init() {
	add[string, int](Descriptor{Kind: "Book", Tagged: true})
	add[string, bool](Descriptor{Kind: "Loan"})
}
"#;
    let kinds = r#"package kinds

import (
	"example.test/shelf/catalog"
	"example.test/shelf/resource"
	"github.com/danielgtaylor/huma/v2"
)

const KindBook = "Book"

type Book struct{ Title string }
type Loan struct{ Days int }

var bindings = map[string]func(api huma.API, cfg resource.Config){}

func register[T any, S any](kind string, fresh func() T) {
	if _, twice := bindings[kind]; twice {
		panic(kind)
	}
	bindings[kind] = func(api huma.API, cfg resource.Config) {
		resource.Register(api, cfg, fresh)
	}
}

func init() {
	register[*Book, Book](KindBook, func() *Book { return &Book{} })
	register[*Loan, Loan]("Loan", func() *Loan { return &Loan{} })
}

func Wire(api huma.API, base string, stores map[string]any) {
	configFor := func(d catalog.Descriptor) (resource.Config, bool) {
		if _, ok := stores[d.Kind]; !ok {
			return resource.Config{}, false
		}
		return resource.Config{Kind: d.Kind, Base: base, Tagged: d.Tagged}, true
	}
	for _, d := range catalog.Default.All() {
		cfg, ok := configFor(d)
		if !ok {
			continue
		}
		wire, ok := bindings[d.Kind]
		if !ok {
			continue
		}
		wire(api, cfg)
	}
}
"#;
    let main = r#"package main

import (
	"net/http"

	"example.test/shelf/kinds"
	"github.com/danielgtaylor/huma/v2"
	"github.com/danielgtaylor/huma/v2/adapters/humago"
)

func main() {
	mux := http.NewServeMux()
	api := humago.New(mux, huma.DefaultConfig("Shelf", "1"))
	kinds.Wire(api, "/v0", stores())
	http.ListenAndServe(":80", mux)
}
"#;
    routes(
        &[
            ("resource/resource.go", resource),
            ("catalog/catalog.go", catalog),
            ("kinds/kinds.go", kinds),
            ("main.go", main),
        ],
        &["GET /v0/books", "GET /v0/books/tags", "GET /v0/loans"],
    );
}

#[test]
fn a_method_that_the_wrapper_around_the_handler_checks() {
    let main = r#"package main

import "net/http"

type wrapFunc func(method string, h http.HandlerFunc) http.Handler

type Registrar interface {
	Register(method, path string, h http.HandlerFunc)
}

type Default struct {
	mux  *http.ServeMux
	wrap wrapFunc
}

type Empty struct{}

func (Empty) Register(_, _ string, _ http.HandlerFunc) {}

func (r *Default) Register(method, path string, h http.HandlerFunc) {
	wrapped := r.wrap(method, h)
	r.mux.Handle(path, wrapped)
}

type middleware struct {
	ensure wrapFunc
}

func (m *middleware) set(s *server) {
	m.ensure = func(method string, h http.HandlerFunc) http.Handler {
		return s.installed(s.ensure(method, h))
	}
}

func (m *middleware) wrap(method string, h http.HandlerFunc) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		m.ensure(method, h).ServeHTTP(w, r)
	})
}

type server struct {
	reg Registrar
	ready bool
}

func (s *server) installed(h http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if !s.ready {
			http.Redirect(w, r, "/install", http.StatusFound)
			return
		}
		h.ServeHTTP(w, r)
	})
}

func (s *server) ensure(method string, h func(http.ResponseWriter, *http.Request)) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		m := r.Method
		if m != method {
			http.Error(w, "only "+method, http.StatusMethodNotAllowed)
			return
		}
		h(w, r)
	}
}

func (s *server) books(w http.ResponseWriter, r *http.Request) { w.Write([]byte("ok")) }

func main() {
	mux := http.NewServeMux()
	mw := &middleware{}
	s := &server{reg: &Default{mux: mux, wrap: mw.wrap}}
	mw.set(s)
	s.reg.Register(http.MethodGet, "/books", s.books)
	s.reg.Register(http.MethodPost, "/books/add", s.books)
	http.ListenAndServe(":80", mux)
}
"#;
    routes(&[("main.go", main)], &["GET /books", "POST /books/add"]);
}

#[test]
fn beego_comments_beside_routes_in_code() {
    let main = r#"package main

import "github.com/beego/beego/v2/server/web"

type Api struct{ web.Controller }

// ListBooks
// @Title ListBooks
// @router /api/list-books [get]
func (c *Api) ListBooks() { c.ServeJSON() }

// AddBook
// @router /add-book [post]
func (c *Api) AddBook() { c.ServeJSON() }

// GetLoan
// @router /get-loan [get]
func (c *Api) GetLoan() { c.ServeJSON() }

func init() {
	ns := web.NewNamespace("/api", web.NSInclude(&Api{}))
	web.AddNamespace(ns)
	web.Router("/api/list-books", &Api{}, "GET:ListBooks")
	web.Router("/api/add-book", &Api{}, "POST:AddBook")
}

func main() { web.Run() }
"#;
    routes(
        &[("main.go", main)],
        &[
            "GET /api/get-loan",
            "GET /api/list-books",
            "POST /api/add-book",
        ],
    );
}

#[test]
fn an_application_with_a_router_inside_and_groups_in_groups() {
    let app = r#"package main

import "github.com/gofiber/fiber/v2"

type Base struct{ *fiber.App }

type App struct {
	Base
	name string
}

func list(c *fiber.Ctx) error { return c.SendStatus(204) }

func (a *App) within(prefix string, add func(r fiber.Router)) { add(a.Group(prefix)) }

func addBooks(r fiber.Router) { r.Get("/books", list) }

func main() {
	app := App{Base: Base{fiber.New()}, name: "shelf"}
	app.Get("/health", list)
	api := app.Group("/api")
	v1 := api.Group("/v1")
	addBooks(v1)
	app.within("/v2", func(r fiber.Router) { addBooks(r) })
	app.Listen(":80")
}
"#;
    routes(
        &[("go.mod", "module example.test/shelf\n"), ("main.go", app)],
        &["GET /api/v1/books", "GET /health", "GET /v2/books"],
    );
}

#[test]
fn groups_nested_deeper_than_twice() {
    let web = r#"package web

import "github.com/go-chi/chi/v5"

type Router struct {
	mux    *chi.Mux
	prefix string
}

func New() *Router { return &Router{mux: chi.NewRouter()} }

func (r *Router) Group(pattern string, fn func()) {
	before := r.prefix
	r.prefix += pattern
	fn()
	r.prefix = before
}

func (r *Router) Get(pattern string, h any) { r.mux.Get(r.prefix+pattern, h) }

func (r *Router) Mount(pattern string, sub *Router) { r.mux.Mount(pattern, sub.mux) }
"#;
    let main = r#"package main

import (
	"net/http"

	"example.test/shelf/web"
)

func list(w http.ResponseWriter, r *http.Request) { w.WriteHeader(http.StatusNoContent) }

func addPages(m *web.Router) { m.Get("/pages", list) }

func api() *web.Router {
	m := web.New()
	m.Group("/shelves/{shelf}", func() {
		m.Group("/books", func() {
			m.Group("/{book}", func() {
				m.Group("/parts", func() {
					m.Group("/{part}", func() { addPages(m) })
					m.Get("", list)
				})
			})
		})
		m.Get("/owner", list)
	})
	return m
}

func main() {
	root := web.New()
	root.Mount("/api/v1", api())
	http.ListenAndServe(":80", root)
}
"#;
    routes(
        &[
            ("go.mod", "module example.test/shelf\n"),
            ("web/web.go", web),
            ("main.go", main),
        ],
        &[
            "GET /api/v1/shelves/{shelf}/books/{book}/parts",
            "GET /api/v1/shelves/{shelf}/books/{book}/parts/{part}/pages",
            "GET /api/v1/shelves/{shelf}/owner",
        ],
    );
}

#[test]
fn a_spec_that_leaves_the_prefix_out() {
    let main = r#"package main

import "github.com/gin-gonic/gin"

func done(c *gin.Context) { c.Status(204) }

func main() {
	r := gin.New()
	api := r.Group("/Api/v1")
	api.GET("/books", done)
	api.POST("/books", done)
	api.GET("/books/:id", done)
	r.GET("/health", done)
	r.Run()
}
"#;
    let spec = r#"{
  "swagger": "2.0",
  "info": {"title": "Shelf", "version": "1"},
  "basePath": "/FILLED-IN-LATER/Api/v1",
  "paths": {
    "/books": {
      "get": {"summary": "All books", "responses": {"204": {"description": "None"}}},
      "post": {"summary": "Add one", "responses": {"204": {"description": "None"}}}
    },
    "/books/{book}": {
      "get": {
        "summary": "One book",
        "parameters": [{"name": "book", "in": "path", "required": true, "type": "string"}],
        "responses": {"204": {"description": "None"}}
      }
    },
    "/authors": {"get": {"responses": {"204": {"description": "None"}}}}
  }
}"#;
    let api = read(&[("main.go", main), ("api/swagger.json", spec)]);
    assert_eq!(
        keys(&api),
        [
            "GET /Api/v1/authors",
            "GET /Api/v1/books",
            "GET /Api/v1/books/{book}",
            "GET /health",
            "POST /Api/v1/books",
        ]
    );
}

#[test]
fn a_helper_that_nobody_calls_adds_nothing_twice() {
    let made = r#"package made

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

type Books interface {
	List(w http.ResponseWriter, r *http.Request)
}

type Options struct {
	Base   string
	Router chi.Router
}

func Handler(b Books) http.Handler { return HandlerWithOptions(b, Options{}) }

func HandlerFromMux(b Books, r chi.Router) http.Handler {
	return HandlerWithOptions(b, Options{Router: r})
}

func HandlerFromMuxWithBase(b Books, r chi.Router, base string) http.Handler {
	return HandlerWithOptions(b, Options{Base: base, Router: r})
}

func HandlerWithOptions(b Books, o Options) http.Handler {
	r := o.Router
	if r == nil {
		r = chi.NewRouter()
	}
	r.Group(func(r chi.Router) {
		r.Get(o.Base+"/books", b.List)
	})
	return r
}
"#;
    let main = r#"package main

import (
	"net/http"

	"github.com/go-chi/chi/v5"

	"example.test/shelf/made"
)

type books struct{}

func (books) List(w http.ResponseWriter, r *http.Request) { w.WriteHeader(204) }

func main() {
	r := chi.NewRouter()
	r.Mount("/api/", made.Handler(books{}))
	http.ListenAndServe(":80", r)
}
"#;
    routes(
        &[("made/made.go", made), ("main.go", main)],
        &["GET /api/books"],
    );
}

#[test]
fn iris_parties_in_every_form() {
    let main = r##"package main

import (
	"github.com/kataras/iris/v12"
	"github.com/kataras/iris/v12/core/router"
	"github.com/kataras/iris/v12/versioning"
)

func done(ctx iris.Context) { ctx.StatusCode(204) }

type books struct{}

func (b *books) Configure(r router.Party) {
	r.Get("/", done)
	r.Get("/{id:uint64}", done)
}

func authors(p iris.Party) { p.Get("/", done) }

func main() {
	app := iris.New()
	app.PartyConfigure("/books", new(books))
	app.PartyFunc("/authors", authors)
	v1 := versioning.NewGroup(app.Party("/v"), ">=1 <2")
	v1.Get("/loans", done)
	api := app.Party("/api", done).AllowMethods(iris.MethodOptions)
	{
		api.HandleMany("GET POST", "/pens /inks", done)
		api.None("/hidden", done)
		api.CreateRoutes([]string{"PUT"}, "/made", done)
	}
	app.Handle("DELETE", "/last", done)
	app.Listen(":80")
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "DELETE /last",
            "GET /api/inks",
            "GET /api/pens",
            "GET /authors",
            "GET /books",
            "GET /books/{id}",
            "GET /v/loans",
            "POST /api/inks",
            "POST /api/pens",
            "PUT /api/made",
        ],
    );
}

#[test]
fn iris_modules_with_children() {
    let main = r##"package main

import (
	"sync"
	"github.com/kataras/iris/v12"
)

type Module struct {
	Path     string
	Handler  func(p iris.Party)
	Children []Module
}

type Server struct {
	app     *iris.Application
	modules []Module
	wg      sync.WaitGroup
}

func done(ctx iris.Context) { ctx.StatusCode(204) }

func Party() Module {
	handler := func(index iris.Party) {
		index.Get("/", done)
		index.Get("/{id:uint}", done).Name = "one"
		index.Post("/", done)
	}
	return Module{Path: "/books", Handler: handler}
}

func All() Module {
	handler := func(v1 iris.Party) { v1.Get("/health", done) }
	return Module{Path: "/api/v1", Handler: handler, Children: []Module{Party()}}
}

func NewServer() *Server { return &Server{app: iris.New()} }

func (s *Server) Add(modules ...Module) { s.modules = append(s.modules, modules...) }

func (s *Server) init(modules []Module) {
	for _, mod := range modules {
		s.wg.Add(1)
		go func(mod Module) {
			defer s.wg.Done()
			sub := s.app.PartyFunc(mod.Path, mod.Handler)
			for _, child := range mod.Children {
				sub.PartyFunc(child.Path, child.Handler)
			}
		}(mod)
	}
	s.wg.Wait()
}

func (s *Server) Run() {
	s.init(s.modules)
	s.app.Listen(":80")
}

func main() {
	server := NewServer()
	server.Add(All())
	server.Run()
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "GET /api/v1/books",
            "GET /api/v1/books/{id}",
            "GET /api/v1/health",
            "POST /api/v1/books",
        ],
    );
}

#[test]
fn iris_mvc_in_every_form() {
    let main = r##"package main

import (
	"github.com/kataras/iris/v12"
	"github.com/kataras/iris/v12/mvc"
)

type Books struct{ Ctx iris.Context }

func (c *Books) BeforeActivation(b mvc.BeforeActivation) {
	b.Handle("GET", "/special/{id:int}", "Special")
}
func (c *Books) Special(id int) string        { return "" }
func (c *Books) Get() string                  { return "" }
func (c *Books) GetBy(id int64) string        { return "" }
func (c *Books) PostLoanBy(id int64) string   { return "" }

type Root struct{}

func (c *Root) GetHealth() string { return "" }

func setup(app *mvc.Application) { app.Handle(new(Books)) }

func main() {
	app := iris.New()
	api := app.Party("/api")
	mvc.Configure(api.Party("/books"), setup)
	mvc.New(api).Handle(new(Root))
	m := mvc.New(app)
	m.Party("/shelves").Handle(&Books{})
	app.Run(iris.Addr(":80"))
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "GET /api/books",
            "GET /api/books/special/{id}",
            "GET /api/books/{param1}",
            "GET /api/health",
            "GET /shelves",
            "GET /shelves/special/{id}",
            "GET /shelves/{param1}",
            "POST /api/books/loan/{param1}",
            "POST /shelves/loan/{param1}",
        ],
    );
}

#[test]
fn iris_with_functions_that_get_their_arguments() {
    let main = r##"package main

import (
	"github.com/kataras/iris/v12"
)

type Input struct {
	Name string `json:"name"`
}

func one(id int) string        { return "" }
func add(in Input) (Input, error) { return in, nil }

type routes interface{ Add(app *iris.Application, prefix string) }

type shelf struct{}

func (shelf) Add(app *iris.Application, prefix string) {
	app.Party(prefix + "/shelf").ConfigureContainer(func(api *iris.APIContainer) {
		api.Get("/{id:int}", one)
		api.Post("/", add)
		api.Party("/inner").Get("/{id:int}", one)
	})
}

func main() {
	app := iris.Default()
	for _, r := range []routes{shelf{}} {
		r.Add(app, "/v2")
	}
	app.Listen(":80")
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "GET /v2/shelf/inner/{id}",
            "GET /v2/shelf/{id}",
            "POST /v2/shelf",
        ],
    );
}

#[test]
fn gin_ways_to_register() {
    let main = r##"package main

import (
	"net/http"
	"github.com/gin-gonic/gin"
)

func done(c *gin.Context) { c.Status(204) }

type Controller interface{ Register(r gin.IRouter) }

type books struct{}

func (books) Register(r gin.IRouter) { r.GET("/books", done) }

type authors struct{ gin.IRouter }

func (a *authors) add() { a.POST("/authors", done) }

type entry struct {
	method, path string
	h            gin.HandlerFunc
}

var table = map[string][]entry{
	"/v2": {{http.MethodGet, "/pens", done}, {http.MethodPut, "/pens/:id", done}},
}

type Engine struct {
	*gin.Engine
}

func main() {
	r := &Engine{gin.Default()}
	base := &r.RouterGroup
	base.GET("/health", done)
	r.Handle("LINK", "/link", done)
	r.Match([]string{"GET", http.MethodPost}, "/both", done)
	api := r.Group("/api")
	for _, c := range []Controller{books{}} {
		c.Register(api)
	}
	(&authors{api}).add()
	for prefix, entries := range table {
		g := r.Group(prefix)
		for _, e := range entries {
			switch e.method {
			case http.MethodGet:
				g.GET(e.path, e.h)
			case http.MethodPut:
				g.PUT(e.path, e.h)
			}
		}
	}
	http.ListenAndServe(":80", r)
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "GET /api/books",
            "GET /both",
            "GET /health",
            "GET /v2/pens",
            "LINK /link",
            "POST /api/authors",
            "POST /both",
            "PUT /v2/pens/{id}",
        ],
    );
}

#[test]
fn echo_ways_to_register() {
    let main = r##"package main

import (
	"net/http"
	"github.com/labstack/echo/v4"
)

func done(c echo.Context) error { return c.NoContent(204) }

type Router interface {
	GET(path string, h echo.HandlerFunc, m ...echo.MiddlewareFunc) *echo.Route
	Add(method, path string, h echo.HandlerFunc, m ...echo.MiddlewareFunc) *echo.Route
}

func RegisterHandlers(router Router, base string) {
	router.GET(base+"/books", done)
	router.Add("PATCH", base+"/books/:id", done)
}

type Server struct {
	*echo.Echo
	api *echo.Group
}

func NewServer() *Server {
	s := &Server{Echo: echo.New()}
	s.api = s.Group("/api")
	return s
}

func main() {
	s := NewServer()
	RegisterHandlers(s, "")
	RegisterHandlers(s.api, "/v1")
	s.Match([]string{http.MethodGet, http.MethodHead}, "/both", done)
	s.Router().Add("GET", "/direct", done)
	inner := s.api.Group("/inner")
	inner.DELETE("", done)
	s.Logger.Fatal(s.Start(":80"))
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "DELETE /api/inner",
            "GET /api/v1/books",
            "GET /books",
            "GET /both",
            "GET /direct",
            "HEAD /both",
            "PATCH /api/v1/books/{id}",
            "PATCH /books/{id}",
        ],
    );
}

#[test]
fn fiber_ways_to_register() {
    let main = r##"package main

import (
	"github.com/gofiber/fiber/v2"
)

func done(c *fiber.Ctx) error { return c.SendStatus(204) }

func sub() *fiber.App {
	app := fiber.New()
	app.Get("/list", done)
	return app
}

type Handler struct{ prefix string }

func (h Handler) Routes(r fiber.Router) fiber.Router {
	g := r.Group(h.prefix)
	g.Get("/", done).Post("/", done)
	return g
}

func main() {
	app := fiber.New()
	app.Route("/books", func(r fiber.Router) {
		r.Get("/", done).Name("list")
		r.Get("/:id<int>", done)
	}, "books.")
	app.Mount("/sub", sub())
	app.Use("/used", sub())
	app.Add("PUT", "/added", done)
	Handler{"/authors"}.Routes(app).Get("/one", done)
	app.Listen(":80")
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "GET /authors/",
            "GET /authors/one",
            "GET /books/",
            "GET /books/{id}",
            "GET /sub/list",
            "GET /used/list",
            "POST /authors/",
            "PUT /added",
        ],
    );
}

#[test]
fn fiber_3_ways_to_register() {
    let main = r##"package main

import (
	"github.com/gofiber/fiber/v3"
)

func done(c fiber.Ctx) error { return c.SendStatus(204) }

func main() {
	app := fiber.New()
	app.RouteChain("/chain").Get(done).Post(done)
	app.Add([]string{"GET", "PUT"}, "/added", done)
	sub := fiber.New()
	sub.Get("/list", done)
	app.Use("/used", sub)
	app.Use([]string{"/a", "/b"}, sub)
	app.Listen(":80")
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "GET /a/list",
            "GET /added",
            "GET /b/list",
            "GET /chain",
            "GET /used/list",
            "POST /chain",
            "PUT /added",
        ],
    );
}

#[test]
fn chi_ways_to_register() {
    let main = r##"package main

import (
	"net/http"
	"github.com/go-chi/chi/v5"
)

func done(w http.ResponseWriter, r *http.Request) { w.WriteHeader(204) }

type books struct{}

func (rs books) Routes() chi.Router {
	r := chi.NewRouter()
	r.Get("/", done)
	r.Route("/{id}", func(r chi.Router) {
		r.Use(check)
		r.Put("/", done)
	})
	return r
}

func check(next http.Handler) http.Handler { return next }

func admin() http.Handler {
	r := chi.NewRouter()
	r.Get("/users", done)
	return r
}

func main() {
	r := chi.NewRouter()
	r.Mount("/books", books{}.Routes())
	r.Mount("/admin", check(admin()))
	r.With(check).Get("/with", done)
	r.Method("GET", "/method", http.HandlerFunc(done))
	r.MethodFunc(http.MethodPost, "/method", done)
	r.Handle("DELETE /spelled", http.HandlerFunc(done))
	r.Group(func(r chi.Router) {
		r.Use(check)
		r.Get("/grouped", done)
	})
	http.ListenAndServe(":80", r)
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "DELETE /spelled",
            "GET /admin/users",
            "GET /books",
            "GET /grouped",
            "GET /method",
            "GET /with",
            "POST /method",
            "PUT /books/{id}",
        ],
    );
}

#[test]
fn gorilla_ways_to_register() {
    let main = r##"package main

import (
	"net/http"
	"github.com/gorilla/mux"
)

func done(w http.ResponseWriter, r *http.Request) { w.WriteHeader(204) }

type Route struct {
	Name, Method, Pattern string
	HandlerFunc           http.HandlerFunc
}

type Routes []Route

var routes = Routes{
	{"List", "GET", "/books", done},
	{"Add", "POST", "/books", done},
}

func NewRouter() *mux.Router {
	router := mux.NewRouter().StrictSlash(true)
	for _, route := range routes {
		var handler http.Handler
		handler = route.HandlerFunc
		router.Methods(route.Method).Path(route.Pattern).Name(route.Name).Handler(handler)
	}
	return router
}

func sub() http.Handler {
	r := mux.NewRouter()
	r.HandleFunc("/plugin/list", done).Methods("GET")
	return r
}

func main() {
	r := NewRouter()
	s := r.PathPrefix("/api").Subrouter()
	s.HandleFunc("/one", done).Methods(http.MethodGet, http.MethodOptions)
	s.Path("/two").Methods("PUT").HandlerFunc(done)
	s.NewRoute().Path("/three").Methods("GET").HandlerFunc(done)
	s.Methods("DELETE").Subrouter().HandleFunc("/four", done)
	r.PathPrefix("/plugin").Handler(sub())
	http.Handle("/", r)
	http.ListenAndServe(":80", nil)
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "DELETE /api/four",
            "GET /api/one",
            "GET /api/three",
            "GET /books",
            "GET /plugin/list",
            "OPTIONS /api/one",
            "POST /books",
            "PUT /api/two",
        ],
    );
}

#[test]
fn standard_library_ways_to_register() {
    let main = r##"package main

import (
	"net/http"
)

func done(w http.ResponseWriter, r *http.Request) { w.WriteHeader(204) }

func users() http.Handler {
	mux := http.NewServeMux()
	mux.HandleFunc("GET /list", done)
	mux.Handle("POST /", http.HandlerFunc(done))
	return mux
}

func whole() *http.ServeMux {
	mux := http.NewServeMux()
	mux.HandleFunc("GET /whole/list", done)
	return mux
}

type API struct {
	mux    *http.ServeMux
	prefix string
}

func (a *API) handle(method, path string, h http.HandlerFunc) {
	a.mux.HandleFunc(method+" "+a.prefix+path, h)
}

func byMethod(w http.ResponseWriter, r *http.Request) {
	switch r.Method {
	case http.MethodGet:
		w.WriteHeader(200)
	case http.MethodPost:
		w.WriteHeader(201)
	default:
		http.Error(w, "no", http.StatusMethodNotAllowed)
	}
}

func main() {
	mux := http.NewServeMux()
	mux.Handle("/users/", http.StripPrefix("/users", users()))
	mux.Handle("/whole/", whole())
	api := &API{mux: mux, prefix: "/api"}
	api.handle(http.MethodGet, "/books", done)
	api.handle("DELETE", "/books/{id}", done)
	mux.HandleFunc("/method", byMethod)
	server := &http.Server{Addr: ":80", Handler: mux}
	server.ListenAndServe()
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "DELETE /api/books/{id}",
            "GET /api/books",
            "GET /method",
            "GET /users/list",
            "GET /whole/list",
            "POST /method",
            "POST /users/",
        ],
    );
}

#[test]
fn httprouter_ways_to_register() {
    let main = r##"package main

import (
	"net/http"
	"github.com/julienschmidt/httprouter"
)

func done(w http.ResponseWriter, r *http.Request, _ httprouter.Params) { w.WriteHeader(204) }
func plain(w http.ResponseWriter, r *http.Request)                     { w.WriteHeader(204) }

type Router struct{ *httprouter.Router }

func (r *Router) GET(path string, h httprouter.Handle)  { r.Handle("GET", path, h) }
func (r *Router) POST(path string, h httprouter.Handle) { r.Handle("POST", path, h) }

type Admin struct {
	*Router
	prefix string
}

func (a *Admin) GET(path string, h httprouter.Handle) { a.Router.GET(a.prefix+path, h) }

func main() {
	r := &Router{httprouter.New()}
	r.GET("/books", done)
	r.POST("/books", done)
	r.HandlerFunc(http.MethodPut, "/plain", plain)
	r.Handler("DELETE", "/plain/:id", http.HandlerFunc(plain))
	admin := &Admin{r, "/admin"}
	admin.GET("/books", done)
	admin.POST("/raw", done)
	http.ListenAndServe(":80", r)
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "DELETE /plain/{id}",
            "GET /admin/books",
            "GET /books",
            "POST /books",
            "POST /raw",
            "PUT /plain",
        ],
    );
}

#[test]
fn parts_put_together_by_a_container() {
    let main = r##"package main

import (
	"context"
	"net/http"
	"github.com/gin-gonic/gin"
	"go.uber.org/fx"
)

type Handler struct{ name string }

func NewHandler() *Handler { return &Handler{name: "a"} }

func (h *Handler) List(c *gin.Context) { c.Status(204) }

func NewEngine() *gin.Engine { return gin.New() }

func Register(r *gin.Engine, h *Handler) {
	v1 := r.Group("/api/v1")
	v1.GET("/books", h.List)
}

func Start(lc fx.Lifecycle, r *gin.Engine) {
	lc.Append(fx.Hook{OnStart: func(ctx context.Context) error {
		go http.ListenAndServe(":80", r)
		return nil
	}})
}

func main() {
	fx.New(
		fx.Provide(NewHandler, NewEngine),
		fx.Invoke(Register, Start, func(r *gin.Engine, h *Handler) { r.GET("/health", h.List) }),
	).Run()
}
"##;
    routes(&[("main.go", main)], &["GET /api/v1/books", "GET /health"]);
}

#[test]
fn paths_put_together() {
    let main = r##"package main

import (
	"fmt"
	"net/url"
	"path"
	"strings"
	"github.com/gin-gonic/gin"
)

const Version = 2

const (
	Books   = "/books"
	OneBook = Books + "/:" + ID
	ID      = "id"
)

type Group struct {
	name string
	opts []func(*gin.RouterGroup)
}

func done(c *gin.Context) { c.Status(204) }

func With(add func(*gin.RouterGroup)) func(*Group) {
	return func(g *Group) { g.opts = append(g.opts, add) }
}

func NewGroup(name string, options ...func(*Group)) *Group {
	g := &Group{name: name}
	for _, option := range options {
		option(g)
	}
	return g
}

func (g *Group) mount(r *gin.Engine) {
	inner := r.Group(g.name)
	for i := range g.opts {
		g.opts[i](inner)
	}
}

func handle[T any](r gin.IRoutes, p string, h func(T) error) {
	r.POST(p, func(c *gin.Context) { c.Status(204) })
}

var Router = gin.New()

func init() { Router.GET("/early", done) }

func main() {
	base := fmt.Sprintf("/v%d", Version)
	api := Router.Group(base)
	api.GET(Books, done)
	api.GET(OneBook, done)
	api.GET(path.Join(Books, "all"), done)
	joined, _ := url.JoinPath("/joined", "one")
	api.GET(joined, done)
	add := api.PUT
	add("/kept", done)
	api.DELETE(strings.Join([]string{"", "a", "b"}, "/"), done)
	handle[string](api, "/typed", nil)
	NewGroup("/late", With(func(r *gin.RouterGroup) { r.GET("/x", done) })).mount(Router)
	Router.Run()
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "DELETE /v2/a/b",
            "GET /early",
            "GET /late/x",
            "GET /v2/books",
            "GET /v2/books/all",
            "GET /v2/books/{id}",
            "GET /v2/joined/one",
            "POST /v2/typed",
            "PUT /v2/kept",
        ],
    );
}

#[test]
fn hertz_ways_to_register() {
    let main = r##"package main

import (
	"context"
	"github.com/cloudwego/hertz/pkg/app"
	"github.com/cloudwego/hertz/pkg/app/server"
)

func done(ctx context.Context, c *app.RequestContext) { c.Status(204) }

func mw() []app.HandlerFunc { return nil }

func Register(r *server.Hertz) {
	root := r.Group("/", mw()...)
	{
		_api := root.Group("/api", mw()...)
		{
			_v1 := _api.Group("/v1", mw()...)
			_v1.GET("/books", append(mw(), done)...)
			_books := _v1.Group("/books", mw()...)
			_books.POST("/:id", append(mw(), done)...)
		}
	}
}

func main() {
	h := server.Default()
	Register(h)
	h.Any("/any", done)
	h.Handle("PUT", "/put", done)
	h.Spin()
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "DELETE /any",
            "GET /any",
            "GET /api/v1/books",
            "PATCH /any",
            "POST /any",
            "POST /api/v1/books/{id}",
            "PUT /any",
            "PUT /put",
        ],
    );
}

#[test]
fn go_restful_ways_to_register() {
    let main = r##"package main

import (
	"net/http"
	restful "github.com/emicklei/go-restful/v3"
)

func done(req *restful.Request, resp *restful.Response) { resp.WriteHeader(204) }

type Books struct{}

func (b Books) WebService() *restful.WebService {
	ws := new(restful.WebService)
	ws.Path("/books").Consumes(restful.MIME_JSON).Produces(restful.MIME_JSON)
	ws.Route(ws.GET("/").To(done).Doc("all"))
	ws.Route(ws.GET("/{id}").To(done).Param(ws.PathParameter("id", "the book")))
	ws.Route(ws.Method("PATCH").Path("/{id}").To(done))
	return ws
}

func (b Books) AddTo(container *restful.Container) {
	ws := &restful.WebService{}
	ws.Path("/more")
	for _, p := range []string{"/a", "/b"} {
		ws.Route(ws.PUT(p).To(done))
	}
	container.Add(ws)
}

func main() {
	restful.DefaultContainer.Add(Books{}.WebService())
	wsContainer := restful.NewContainer()
	Books{}.AddTo(wsContainer)
	http.ListenAndServe(":80", wsContainer)
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "GET /books",
            "GET /books/{id}",
            "PATCH /books/{id}",
            "PUT /more/a",
            "PUT /more/b",
        ],
    );
}

#[test]
fn beego_ways_to_register() {
    let main = r##"package main

import (
	beego "github.com/beego/beego/v2/server/web"
	"github.com/beego/beego/v2/server/web/context"
)

type BookController struct{ beego.Controller }

func (c *BookController) Get()    { c.ServeJSON() }
func (c *BookController) Post()   { c.ServeJSON() }
func (c *BookController) All()    { c.ServeJSON() }
func (c *BookController) Remove() { c.ServeJSON() }

func done(ctx *context.Context) { ctx.Output.SetStatus(204) }

func main() {
	ns := beego.NewNamespace("/v1",
		beego.NSRouter("/all", &BookController{}, "get:All"),
		beego.NSNamespace("/inner",
			beego.NSRouter("/x", &BookController{}, "delete,post:Remove"),
			beego.NSGet("/fn", done),
		),
	)
	beego.AddNamespace(ns)
	beego.Router("/books", &BookController{}, "get:All;post:Post")
	beego.Get("/health", done)
	beego.CtrlGet("/ctrl", (*BookController).All)
	beego.Handler("/raw", nil)
	beego.Run()
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "DELETE /raw",
            "DELETE /v1/inner/x",
            "GET /books",
            "GET /ctrl",
            "GET /health",
            "GET /raw",
            "GET /v1/all",
            "GET /v1/inner/fn",
            "PATCH /raw",
            "POST /books",
            "POST /raw",
            "POST /v1/inner/x",
            "PUT /raw",
        ],
    );
}

#[test]
fn huma_ways_to_register() {
    let main = r##"package main

import (
	"context"
	"net/http"
	"github.com/danielgtaylor/huma/v2"
	"github.com/danielgtaylor/huma/v2/adapters/humachi"
	"github.com/go-chi/chi/v5"
)

type Out struct{ Body struct{ OK bool `json:"ok"` } }

func done(ctx context.Context, in *struct{}) (*Out, error) { return nil, nil }

type Books struct{}

func (b *Books) RegisterList(api huma.API) { huma.Get(api, "/list", done) }

func main() {
	r := chi.NewMux()
	api := humachi.New(r, huma.DefaultConfig("Shelf", "1"))
	huma.Register(api, huma.Operation{Method: http.MethodGet, Path: "/one", OperationID: "one"}, done)
	huma.Post(api, "/two", done)
	grp := huma.NewGroup(api, "/v1")
	huma.Get(grp, "/three", done)
	huma.AutoRegister(huma.NewGroup(grp, "/books"), &Books{})
	r.Route("/api", func(r chi.Router) {
		inner := humachi.New(r, huma.DefaultConfig("Inner", "1"))
		huma.Put(inner, "/four", done)
	})
	http.ListenAndServe(":80", r)
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "GET /one",
            "GET /v1/books/list",
            "GET /v1/three",
            "POST /two",
            "PUT /api/four",
        ],
    );
}

#[test]
fn commands_that_start_the_server() {
    let main = r##"package main

import (
	"net/http"
	"example.com/toyshop/server"
	"github.com/spf13/cobra"
	"github.com/gin-gonic/gin"
)

type Server struct {
	engine *gin.Engine
	root   *gin.RouterGroup
	conf   *Config
}

type Config struct {
	Port    int
	Open    bool
	Prefix  string
	Closed  bool
}

func load() *Config {
	c := &Config{Port: 80, Closed: false}
	conf.Unmarshal("x.yaml", c)
	return c
}

func New(c *Config) *Server {
	s := &Server{engine: gin.New(), conf: c}
	s.root = s.engine.Group("/toys")
	return s
}

func Listen(add func(*gin.RouterGroup), options ...func(*Server)) {
	s := New(load())
	add(s.root)
	if s.conf.Open {
		s.root.GET("/open", done)
	}
	if s.conf.Closed {
		s.root.GET("/closed", done)
	}
	http.ListenAndServe(":80", s.engine)
}

func Add(r *gin.RouterGroup) {
	methods := map[string]func(string, ...gin.HandlerFunc) gin.IRoutes{"GET": r.GET, "POST": r.POST}
	methods["GET"]("/list", done)
	methods["POST"]("/list", done)
}

func done(c *gin.Context) { c.Status(204) }

var root = &cobra.Command{
	Use: "toys",
	Run: func(cmd *cobra.Command, args []string) { Listen(Add) },
}

func main() {
	root.Execute()
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "GET /toys/closed",
            "GET /toys/list",
            "GET /toys/open",
            "POST /toys/list",
        ],
    );
}

#[test]
fn parts_that_add_themselves_to_a_list() {
    let main = r##"package main

import (
	"context"
	"example.com/toyshop/parts"
	"github.com/danielgtaylor/huma/v2"
	"github.com/danielgtaylor/huma/v2/adapters/humaecho"
	"github.com/danielgtaylor/huma/v2/autopatch"
	"github.com/labstack/echo/v4"
)

var registrars []func(huma.API)

func Add(f func(huma.API)) { registrars = append(registrars, f) }

func init() { Add(books) }
func init() { Add(pens) }

type Out struct{ Body string }

func done(ctx context.Context, in *struct{}) (*Out, error) { return nil, nil }

func books(api huma.API) { register(api, huma.Operation{Method: "GET", Path: "/books"}, done) }
func pens(api huma.API) {
	register(api, huma.Operation{Method: "PUT", Path: "/pens"}, done)
	register(api, huma.Operation{Method: "GET", Path: "/pens"}, done)
}

func register[I, O any](api huma.API, op huma.Operation, h func(context.Context, *I) (*O, error)) {
	huma.Register(api, op, h)
}

type grouped struct {
	huma.API
	adapter huma.Adapter
}

func (g *grouped) Adapter() huma.Adapter { return g.adapter }

func bridge(e *echo.Echo, g *echo.Group) huma.API {
	api := humaecho.NewWithGroup(e, g, huma.DefaultConfig("Shelf", "1"))
	return &grouped{API: api, adapter: api.Adapter()}
}

func all(api huma.API) {
	for _, r := range registrars {
		r(api)
	}
	autopatch.AutoPatch(api)
}

func main() {
	e := echo.New()
	all(bridge(e, e.Group("/api/v2")))
	e.Start(":80")
}
"##;
    routes(
        &[("main.go", main)],
        &[
            "GET /api/v2/books",
            "GET /api/v2/pens",
            "PATCH /api/v2/pens",
            "PUT /api/v2/pens",
        ],
    );
}

#[test]
fn a_router_of_a_library_that_adds_a_prefix() {
    let main = r#"package main

import (
	"net/http"

	"example.com/kit/router"
)

func done(w http.ResponseWriter, r *http.Request) { w.WriteHeader(204) }

type Books struct{}

func (b *Books) SetRoutes(admin *router.Admin, public *router.Public) {
	admin.Get("/books", done)
	admin.Post("/books", done)
	admin.Delete("/books/{id}", done)
	public.Get("/health", done)
}
"#;
    let spec = r#"{
  "openapi": "3.0.3",
  "info": {"title": "Shelf", "version": "1"},
  "paths": {
    "/admin/books": {
      "get": {"responses": {"204": {"description": "None"}}},
      "post": {"responses": {"204": {"description": "None"}}}
    },
    "/admin/books/{id}": {
      "delete": {
        "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
        "responses": {"204": {"description": "None"}}
      }
    },
    "/health": {"get": {"responses": {"204": {"description": "None"}}}}
  }
}"#;
    let api = read(&[("main.go", main), ("api/openapi.json", spec)]);
    assert_eq!(
        keys(&api),
        [
            "DELETE /admin/books/{id}",
            "GET /admin/books",
            "GET /health",
            "POST /admin/books",
        ]
    );
    assert!(api.only_in_spec.is_empty(), "{:?}", api.only_in_spec);
}

const KIT: &str = r#"package kit

import "github.com/gofiber/fiber/v2"

func Start(name string) *fiber.App {
	app := fiber.New(fiber.Config{AppName: name})
	app.Get("/state/alive", func(c *fiber.Ctx) error { return c.SendStatus(204) })
	return app
}
"#;

const SHELF_MOD: &str = r#"module example.com/shelf

go 1.22

require (
	example.org/kit v1.4.2
	github.com/gofiber/fiber/v2 v2.52.0
)
"#;

const SHELF_PAGES: &str = r#"package pages

import "github.com/gofiber/fiber/v2"

type Books struct{}

func (b *Books) List(c *fiber.Ctx) error { return c.SendStatus(204) }
func (b *Books) Add(c *fiber.Ctx) error  { return c.SendStatus(204) }
"#;

const SHELF_MAIN: &str = r#"package main

import (
	"example.com/shelf/names"
	"example.com/shelf/pages"
	"example.org/kit"
)

const base = "/shelf/:version"

var books = &pages.Books{}

func main() {
	app := kit.Start("shelf")

	const listPath = base + "/books"
	app.Get(listPath, books.List)
	app.Post(base+names.Added, books.Add)
	app.Listen(":8080")
}
"#;

#[test]
fn an_app_from_a_library_with_paths_in_constants() {
    let names = "package names\n\nconst Added = \"/books/new\"\n";
    let files = [
        ("go.mod", SHELF_MOD),
        ("vendor/example.org/kit/kit.go", KIT),
        ("pages/pages.go", SHELF_PAGES),
        ("names/names.go", names),
        ("main.go", SHELF_MAIN),
    ];
    routes(
        &files,
        &[
            "GET /shelf/{version}/books",
            "GET /state/alive",
            "POST /shelf/{version}/books/new",
        ],
    );
}

#[test]
fn an_app_that_only_a_library_makes() {
    let main = r#"package main

import (
	"github.com/gofiber/fiber/v2"
	"example.org/kit"
)

func apps() []*fiber.App { return []*fiber.App{kit.Start("shelf")} }

func main() { run(apps) }

func run(parts ...any) {}
"#;
    let files = [
        ("go.mod", SHELF_MOD),
        ("vendor/example.org/kit/kit.go", KIT),
        ("main.go", main),
    ];
    routes(&files, &["GET /state/alive"]);
}

#[test]
fn an_app_that_a_library_makes_and_starts() {
    let kit = format!("{KIT}\nfunc Listen(app *fiber.App) {{ app.Listen(\":8080\") }}\n");
    let main = r#"package main

import "example.org/kit"

func main() {
	app := kit.Start("shelf")
	kit.Listen(app)
}
"#;
    let given = r#"package main

import "example.org/kit"

type box struct{ made []any }

func (b *box) provide(part any) error { b.made = append(b.made, part); return nil }

func main() {
	all := &box{}
	all.provide(func() any { return kit.Start("shelf") })
}
"#;
    for main in [main, given] {
        let files = [
            ("go.mod", SHELF_MOD),
            ("vendor/example.org/kit/kit.go", kit.as_str()),
            ("main.go", main),
        ];
        routes(&files, &["GET /state/alive"]);
    }
}

#[test]
fn a_plain_handler_inside_one_of_a_library() {
    let kit = r#"package kit

import "net/http"

type calm struct {
	inner http.Handler
	limit *int
}

func Calm(inner http.Handler, limit *int) http.Handler { return &calm{inner: inner, limit: limit} }

func (c *calm) ServeHTTP(w http.ResponseWriter, r *http.Request) { c.inner.ServeHTTP(w, r) }
"#;
    let main = r#"package main

import (
	"net/http"

	"example.org/kit"
)

func main() {
	limit := 5
	server := &http.Server{Handler: kit.Calm(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/alive":
			w.WriteHeader(204)
		case "/gone":
			w.WriteHeader(410)
		}
	}), &limit)}
	server.ListenAndServe()
}
"#;
    let api = read(&[
        ("go.mod", SHELF_MOD),
        ("vendor/example.org/kit/kit.go", kit),
        ("main.go", main),
    ]);
    let all = keys(&api);
    for path in ["GET /alive", "GET /gone"] {
        assert!(all.iter().any(|k| k == path), "{path} in {all:?}");
    }
}

#[test]
fn an_app_from_a_library_that_is_not_here() {
    let names = "package names\n\nconst Added = \"/books/new\"\n";
    let api = read(&[
        ("go.mod", SHELF_MOD),
        ("pages/pages.go", SHELF_PAGES),
        ("names/names.go", names),
        ("main.go", SHELF_MAIN),
    ]);
    assert_eq!(
        keys(&api),
        [
            "GET /shelf/{version}/books",
            "POST /shelf/{version}/books/new"
        ]
    );
    let look = api
        .needs_look
        .iter()
        .find(|n| n.text == "example.org/kit v1.4.2");
    let look = look.expect("the library is named");
    assert_eq!((look.file.as_str(), look.line), ("go.mod", 6));
}

#[test]
fn a_service_without_a_route_is_not_silent() {
    let main = r#"package main

import "example.org/kit"

func main() { kit.Serve(kit.Books, kit.Pens) }
"#;
    let api = read(&[("go.mod", SHELF_MOD), ("main.go", main)]);
    assert_eq!(keys(&api), Vec::<String>::new());
    let named: Vec<&str> = api.needs_look.iter().map(|n| n.text.as_str()).collect();
    assert!(named.contains(&"example.org/kit v1.4.2"), "{named:?}");
    assert!(
        named.contains(&"github.com/gofiber/fiber/v2 v2.52.0"),
        "{named:?}"
    );
}
