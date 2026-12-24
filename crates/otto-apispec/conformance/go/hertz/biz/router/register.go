package router

import (
	"context"
	"os"

	"github.com/cloudwego/hertz/pkg/app"
	"github.com/cloudwego/hertz/pkg/app/middlewares/server/basic_auth"
	"github.com/cloudwego/hertz/pkg/app/server"
	"github.com/cloudwego/hertz/pkg/protocol/consts"
	"github.com/cloudwego/hertz/pkg/route"

	"example.test/planetarium/biz/handler"
)

const apiV1 = "/api/v1"

// NewServer builds the engine with every route.
func NewServer(address string) *server.Hertz {
	h := server.New(server.WithHostPorts(address))
	h.GET("/ping", handler.Ping)
	h.HEAD("/ping", done)
	h.OPTIONS("/ping", done)
	h.Any("/echo", done)
	h.Handle("LOCK", "/dome", done)
	h.GETEX("/version", done, "version")
	h.Static("/images", "./public")
	h.StaticFile("/favicon.ico", "./public/favicon.ico")
	h.GET("/files/*path", func(ctx context.Context, c *app.RequestContext) { c.String(consts.StatusOK, c.Param("path")) })

	registerShows(h.Group(apiV1))

	admin := h.Group("/admin", basic_auth.BasicAuth(map[string]string{"boss": "letmein"}))
	admin.DELETE("/seats/:row/:seat", done)
	{
		nested := admin.Group("/reports")
		nested.GET("/", done)
		nested.GET("/:year", done)
	}

	h.POST(os.Getenv("APP_HOOK_PATH"), done)
	h.NoRoute(func(ctx context.Context, c *app.RequestContext) { c.String(consts.StatusNotFound, "nothing here") })
	return h
}

func registerShows(root *route.RouterGroup) {
	shows := root.Group("/shows", trace)
	shows.GET("", handler.ListShows)
	shows.POST("", token, handler.CreateShow)
	shows.GET("/:showID", handler.GetShow)
	shows.PUT("/:showID", handler.UpdateShow)
	shows.PATCH("/:showID/title", handler.RenameShow)
	shows.POST("/:showID/poster", handler.UploadPoster)
}

func done(_ context.Context, c *app.RequestContext) { c.SetStatusCode(consts.StatusNoContent) }

func trace(ctx context.Context, c *app.RequestContext) { c.Next(ctx) }

func token(ctx context.Context, c *app.RequestContext) {
	if string(c.GetHeader("Authorization")) != "Bearer letmein" {
		c.Header("WWW-Authenticate", "Bearer")
		c.AbortWithStatusJSON(consts.StatusUnauthorized, map[string]string{"error": "login needed"})
		return
	}
	c.Next(ctx)
}
