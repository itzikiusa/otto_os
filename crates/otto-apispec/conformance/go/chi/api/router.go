package api

import (
	"net/http"
	"os"

	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"

	"example.test/observatory/api/stars"
)

const v1 = "/v1"

func Router() http.Handler {
	r := chi.NewRouter()
	r.Use(middleware.RequestID, middleware.Recoverer)

	r.Get("/", ok)
	r.Head("/probe", ok)
	r.Options("/probe", ok)
	r.Trace("/trace", ok)
	r.Connect("/tunnel", ok)
	r.Handle("/echo", http.HandlerFunc(ok))
	r.HandleFunc("/echo2", ok)
	r.Method(http.MethodPut, "/config", http.HandlerFunc(ok))
	r.MethodFunc("PATCH", "/config", ok)
	r.Query("/search", ok)
	r.Get("/files/*", func(w http.ResponseWriter, r *http.Request) { _, _ = w.Write([]byte(chi.URLParam(r, "*"))) })
	r.Get("/sky/{year:\\d{4}}-{month:[0-9]+}", ok)
	r.Get("/reports/{name}.{format}", ok)

	r.Route(v1, func(r chi.Router) {
		r.Mount("/stars", stars.Resource{}.Routes())
		r.Group(func(r chi.Router) {
			r.Use(requireLogin)
			r.Post("/plates", ok)
			r.Route("/plates/{plateID}", func(r chi.Router) {
				r.Get("/", ok)
				r.With(middleware.NoCache).Delete("/", ok)
			})
		})
		r.With(requireLogin).Get("/profile", ok)
	})
	r.Mount("/admin", admin())

	for _, dome := range domes {
		r.Get("/domes/"+dome+"/status", ok)
	}
	r.Post(os.Getenv("APP_HOOK_PATH"), ok)

	r.NotFound(func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(http.StatusNotFound) })
	r.MethodNotAllowed(func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(http.StatusMethodNotAllowed) })
	return r
}

var domes = []string{"east", "west"}

func admin() chi.Router {
	r := chi.NewRouter()
	r.Use(middleware.BasicAuth("observatory", map[string]string{"boss": "letmein"}))
	r.Get("/users", ok)
	r.Get("/users/{userID}", ok)
	return r
}

func ok(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(http.StatusNoContent) }

func requireLogin(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer letmein" {
			w.Header().Set("WWW-Authenticate", "Bearer")
			http.Error(w, http.StatusText(http.StatusUnauthorized), http.StatusUnauthorized)
			return
		}
		next.ServeHTTP(w, r)
	})
}
