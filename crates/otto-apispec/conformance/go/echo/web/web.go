package web

import (
	"net/http"
	"os"

	"github.com/labstack/echo/v5"
	"github.com/labstack/echo/v5/middleware"

	"example.test/toolshed/tools"
)

const api = "/api"

// New builds the server with every route.
func New() *echo.Echo {
	e := echo.New()
	e.Use(middleware.Recover())

	e.GET("/", func(c *echo.Context) error { return c.HTML(http.StatusOK, "<h1>toolshed</h1>") })
	e.HEAD("/", ok)
	e.OPTIONS("/", ok)
	e.CONNECT("/tunnel", ok)
	e.TRACE("/trace", ok)
	e.Any("/echo", ok)
	e.Match([]string{http.MethodGet, http.MethodPost}, "/ping", ok)
	e.Add("REPORT", "/inventory", ok)

	e.Static("/pictures", "public")
	e.File("/robots.txt", "public/robots.txt")

	v1 := e.Group(api + "/v1")
	h := &tools.Handler{}
	h.Register(v1.Group("/tools"))
	v1.GET("/files/*", func(c *echo.Context) error { return c.String(http.StatusOK, c.Param("*")) })

	members := v1.Group("/members", middleware.KeyAuthWithConfig(keyAuth))
	members.GET("/me", me)
	members.POST("/me/avatar", avatar)
	nested := members.Group("/:memberID")
	nested.DELETE("/loans/:loanID", ok)

	admin := e.Group("")
	admin.Use(middleware.BasicAuth(func(c *echo.Context, user, password string) (bool, error) { return false, nil }))
	admin.PUT("/admin/limits", ok, audit)

	for _, r := range pages {
		e.Add(r.method, r.path, r.handler)
	}
	e.RouteNotFound("/*", func(c *echo.Context) error { return c.NoContent(http.StatusNotFound) })

	e.POST(os.Getenv("APP_HOOK_PATH"), ok)
	return e
}

var pages = []struct {
	method  string
	path    string
	handler echo.HandlerFunc
}{
	{http.MethodGet, "/about", ok},
	{http.MethodPatch, "/settings/:key", ok},
}
