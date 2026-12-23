package server

import (
	"fmt"
	"net/http"
	"os"

	"github.com/gin-gonic/gin"

	"example.test/bookbarn/loans"
	"example.test/bookbarn/shelves"
)

const (
	apiRoot  = "/api"
	v1Prefix = apiRoot + "/v1"
	health   = "/healthz"
)

// New builds the whole engine.
func New() *gin.Engine {
	gin.SetMode(gin.ReleaseMode)
	r := gin.New()
	r.Use(gin.Recovery())

	r.GET(health, func(c *gin.Context) { c.String(http.StatusOK, "ok") })
	r.HEAD(health, func(c *gin.Context) { c.Status(http.StatusOK) })
	r.Any("/echo", echo)
	r.Match([]string{http.MethodGet, "POST"}, "/ping", echo)
	r.Handle("PURGE", "/cache", noContent)
	r.Handle(http.MethodOptions, "/cors", noContent)

	r.Static("/covers", "./public")
	r.StaticFile("/favicon.ico", "./public/favicon.ico")
	r.StaticFS("/downloads", http.Dir("./public"))
	r.StaticFileFS("/robots.txt", "robots.txt", http.Dir("./public"))

	v1 := r.Group(v1Prefix)
	{
		shelves.Register(v1)
		v1.GET("/files/*filepath", showFile)
		v1.POST("/login", login)
	}

	private := v1.Group("/members", requireToken())
	loans.New().Mount(private)

	v2 := r.Group(fmt.Sprintf("%s/v%d", apiRoot, 2))
	v2.Use(requireToken())
	v2.GET("/me", showMe).PUT("/me", updateMe)

	admin := r.Group("/admin", gin.BasicAuth(gin.Accounts{"root": "secret"}))
	admin.DELETE("/shelves/:shelf", noContent)

	for _, rt := range table {
		r.Handle(rt.method, rt.path, rt.handler)
	}

	feed := os.Getenv("FEED_PATH")
	if feed == "" {
		feed = "/feed.xml"
	}
	r.GET(feed, noContent)
	r.GET(os.Getenv("APP_HOOK_PATH"), noContent)
	r.NoRoute(func(c *gin.Context) { c.JSON(http.StatusNotFound, gin.H{"error": "no such page"}) })
	r.NoMethod(func(c *gin.Context) { c.Status(http.StatusMethodNotAllowed) })
	return r
}

type route struct {
	method, path string
	handler      gin.HandlerFunc
}

var table = []route{
	{http.MethodGet, "/reports/daily", noContent},
	{http.MethodPost, "/reports/:kind/rebuild", noContent},
}
