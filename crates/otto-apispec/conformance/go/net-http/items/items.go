package items

import (
	"encoding/json"
	"net/http"
	"strconv"
	"time"
)

type Item struct {
	ID      int       `json:"id"`
	Title   string    `json:"title"`
	Found   time.Time `json:"found"`
	Place   *Place    `json:"place,omitempty"`
	private string
}

type Place struct {
	Hall string `json:"hall"`
	Seat int    `json:"seat"`
}

type createRequest struct {
	Title string `json:"title"`
	Place Place  `json:"place"`
}

type Store struct{}

func NewStore() *Store { return &Store{} }

// Routes adds the item routes below prefix.
func (s *Store) Routes(mux *http.ServeMux, prefix string) {
	mux.HandleFunc("GET "+prefix, s.list)
	mux.HandleFunc("POST "+prefix, s.create)
	mux.HandleFunc("GET "+prefix+"/{itemID}", s.show)
	mux.HandleFunc("PATCH "+prefix+"/{itemID}", s.update())
	mux.HandleFunc("POST "+prefix+"/{itemID}/photos", upload)
}

func (s *Store) list(w http.ResponseWriter, r *http.Request) {
	q := r.URL.Query()
	limit, err := strconv.Atoi(q.Get("limit"))
	if err != nil {
		limit = 20
	}
	if c, err := r.Cookie("hall"); err == nil {
		w.Header().Set("X-Hall", c.Value)
	}
	writeJSON(w, http.StatusOK, map[string]any{"items": []Item{{ID: 1, Title: "hat", Place: &Place{Hall: "A"}}}, "limit": limit})
}

func (s *Store) create(w http.ResponseWriter, r *http.Request) {
	var in createRequest
	if err := json.NewDecoder(r.Body).Decode(&in); err != nil {
		http.Error(w, err.Error(), http.StatusBadRequest)
		return
	}
	writeJSON(w, http.StatusCreated, Item{ID: 1, Title: in.Title, Place: &in.Place})
}

func (s *Store) show(w http.ResponseWriter, r *http.Request) {
	if r.PathValue("itemID") == "0" {
		http.NotFound(w, r)
		return
	}
	writeJSON(w, http.StatusOK, Item{ID: 1})
}

func (s *Store) update() http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		title := r.FormValue("title")
		writeJSON(w, http.StatusOK, Item{Title: title})
	}
}

func upload(w http.ResponseWriter, r *http.Request) {
	file, _, err := r.FormFile("photo")
	if err != nil {
		http.Error(w, "photo missing", http.StatusBadRequest)
		return
	}
	defer file.Close()
	w.WriteHeader(http.StatusCreated)
}

func writeJSON(w http.ResponseWriter, status int, body any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(body)
}
