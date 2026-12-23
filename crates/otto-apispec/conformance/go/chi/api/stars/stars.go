package stars

import (
	"context"
	"encoding/json"
	"net/http"

	"github.com/go-chi/chi/v5"
	"github.com/go-chi/render"
)

type Star struct {
	ID        string  `json:"id"`
	Name      string  `json:"name"`
	Magnitude float32 `json:"magnitude"`
}

type starRequest struct {
	*Star
	Observer string `json:"observer"`
}

func (s *starRequest) Bind(*http.Request) error { return nil }

type key struct{}

// Resource serves the star catalogue.
type Resource struct{}

func (rs Resource) Routes() chi.Router {
	r := chi.NewRouter()
	r.With(paginate).Get("/", rs.List)
	r.Post("/", rs.Create)
	r.Route("/{starID}", func(r chi.Router) {
		r.Use(rs.load)
		r.Get("/", rs.Get)
		r.Put("/", rs.Update)
		r.Delete("/", func(w http.ResponseWriter, r *http.Request) { render.NoContent(w, r) })
	})
	return r
}

func (rs Resource) List(w http.ResponseWriter, r *http.Request) {
	brightest := r.URL.Query().Get("brightest")
	w.Header().Set("X-Brightest", brightest)
	render.JSON(w, r, []Star{{ID: "1", Name: "Vega", Magnitude: 0.5}})
}

func (rs Resource) Create(w http.ResponseWriter, r *http.Request) {
	data := &starRequest{}
	if err := render.Bind(r, data); err != nil {
		render.Status(r, http.StatusBadRequest)
		render.JSON(w, r, map[string]string{"error": err.Error()})
		return
	}
	render.Status(r, http.StatusCreated)
	render.JSON(w, r, data.Star)
}

func (rs Resource) Get(w http.ResponseWriter, r *http.Request) {
	star := r.Context().Value(key{}).(*Star)
	render.JSON(w, r, star)
}

func (rs Resource) Update(w http.ResponseWriter, r *http.Request) {
	var in Star
	if err := json.NewDecoder(r.Body).Decode(&in); err != nil {
		http.Error(w, "bad json", http.StatusBadRequest)
		return
	}
	in.ID = chi.URLParam(r, "starID")
	render.JSON(w, r, in)
}

func (rs Resource) load(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		id := chi.URLParam(r, "starID")
		if id == "0" {
			http.Error(w, http.StatusText(404), 404)
			return
		}
		next.ServeHTTP(w, r.WithContext(context.WithValue(r.Context(), key{}, &Star{ID: id})))
	})
}

func paginate(next http.Handler) http.Handler { return next }
