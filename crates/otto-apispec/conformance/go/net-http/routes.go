package main

import (
	"net/http"
	"os"

	"example.test/lostfound/items"
)

const apiPrefix = "/api"

// routes builds the whole mux with the patterns of Go 1.22 and later.
func routes() http.Handler {
	mux := http.NewServeMux()

	mux.HandleFunc("GET /{$}", home)
	mux.HandleFunc("/healthz", ok) // any method
	mux.HandleFunc("GET /files/{path...}", func(w http.ResponseWriter, r *http.Request) { _, _ = w.Write([]byte(r.PathValue("path"))) })
	mux.HandleFunc("OPTIONS /cors", ok)
	mux.HandleFunc("HEAD /cors", ok)
	mux.Handle("PURGE /cache", http.HandlerFunc(ok))
	mux.Handle("GET /photos/", http.StripPrefix("/photos/", http.FileServer(http.Dir("public"))))
	mux.HandleFunc("GET admin.lostfound.test/stats", ok)

	store := items.NewStore()
	store.Routes(mux, apiPrefix+"/items")

	// A mux of its own below a prefix.
	claims := http.NewServeMux()
	claims.HandleFunc("GET /claims", ok)
	claims.HandleFunc("POST /claims/{claimID}/approve", ok)
	mux.Handle("/staff/", http.StripPrefix("/staff", requireLogin(claims)))

	mux.Handle("DELETE /api/items/{itemID}/photos/{n}", requireLogin(http.HandlerFunc(ok)))
	handle(mux, http.MethodPut, "/api/settings", ok)

	for pattern, h := range map[string]http.HandlerFunc{
		"GET /about":    ok,
		"POST /contact": ok,
	} {
		mux.HandleFunc(pattern, h)
	}

	mux.HandleFunc("POST "+os.Getenv("APP_HOOK_PATH"), ok)
	return logged(mux)
}

func handle(mux *http.ServeMux, method, path string, h http.HandlerFunc) {
	mux.HandleFunc(method+" "+path, h)
}

func home(w http.ResponseWriter, _ *http.Request) {
	w.Header().Set("Content-Type", "text/html; charset=utf-8")
	_, _ = w.Write([]byte("<h1>Lost and found</h1>"))
}

func ok(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(http.StatusNoContent) }

func logged(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { next.ServeHTTP(w, r) })
}

func requireLogin(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer letmein" {
			w.Header().Set("WWW-Authenticate", "Bearer")
			http.Error(w, "login needed", http.StatusUnauthorized)
			return
		}
		next.ServeHTTP(w, r)
	})
}
