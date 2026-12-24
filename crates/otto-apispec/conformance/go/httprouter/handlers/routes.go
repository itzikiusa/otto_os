package handlers

import (
	"net/http"
	"os"

	"github.com/julienschmidt/httprouter"
)

const (
	root    = "/v1"
	letters = root + "/letters"
)

type server struct{ router *httprouter.Router }

// Routes builds the router.
func Routes() *httprouter.Router {
	s := &server{router: httprouter.New()}
	s.register()
	return s.router
}

func (s *server) register() {
	r := s.router
	r.GET("/", index)
	r.HEAD("/", index)
	r.OPTIONS("/letters", none)
	r.GET(letters, listLetters)
	r.POST(letters, requireLogin(sendLetter))
	r.GET(letters+"/:letterId", showLetter)
	r.PUT(letters+"/:letterId", none)
	r.PATCH(letters+"/:letterId/address", none)
	r.DELETE(letters+"/:letterId", requireLogin(none))
	r.Handle("REPORT", "/pigeons", none)
	r.Handler(http.MethodGet, "/pigeons/:ring/flights", http.HandlerFunc(flights))
	r.HandlerFunc(http.MethodGet, "/metrics", func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(http.StatusOK) })
	r.GET("/archive/*filepath", none)
	r.ServeFiles("/stamps/*filepath", http.Dir("public"))
	for path, handle := range map[string]httprouter.Handle{"/about": none, "/terms": none} {
		r.GET(path, handle)
	}
	r.POST(os.Getenv("APP_HOOK_PATH"), none)
	r.NotFound = http.HandlerFunc(http.NotFound)
	r.GlobalOPTIONS = http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(http.StatusNoContent) })
}
