package handler

import (
	"net/http"
	"os"
	"time"

	"github.com/zeromicro/go-zero/rest"
	"github.com/zeromicro/go-zero/rest/httpx"
)

// registerPlain adds routes by hand, without the generator.
func registerPlain(server *rest.Server) {
	server.AddRoute(rest.Route{Method: "GET", Path: "/version", Handler: version}, rest.WithTimeout(time.Second))
	server.AddRoute(rest.Route{
		Method: http.MethodHead,
		Path:   "/ready",
		Handler: func(w http.ResponseWriter, r *http.Request) {
			httpx.Ok(w)
		},
	})
	server.AddRoute(rest.Route{Method: http.MethodPost, Path: os.Getenv("APP_HOOK_PATH"), Handler: version})
}

func version(w http.ResponseWriter, r *http.Request) {
	httpx.OkJson(w, map[string]string{"version": "1.2"})
}
