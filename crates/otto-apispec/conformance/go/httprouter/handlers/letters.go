package handlers

import (
	"encoding/json"
	"io"
	"net/http"

	"github.com/julienschmidt/httprouter"
)

type Letter struct {
	ID      string  `json:"id"`
	Subject string  `json:"subject"`
	Grams   float64 `json:"grams"`
}

func index(w http.ResponseWriter, _ *http.Request, _ httprouter.Params) {
	_, _ = io.WriteString(w, "coo")
}

func none(w http.ResponseWriter, _ *http.Request, _ httprouter.Params) {
	w.WriteHeader(http.StatusNoContent)
}

func listLetters(w http.ResponseWriter, r *http.Request, _ httprouter.Params) {
	if r.FormValue("unread") == "yes" {
		w.Header().Set("X-Unread", "1")
	}
	w.Header().Set("Content-Type", "application/json; charset=utf-8")
	_ = json.NewEncoder(w).Encode([]Letter{{ID: "1", Subject: "hello", Grams: 2.5}})
}

func sendLetter(w http.ResponseWriter, r *http.Request, _ httprouter.Params) {
	raw, err := io.ReadAll(r.Body)
	if err != nil {
		http.Error(w, "unreadable", http.StatusBadRequest)
		return
	}
	var letter Letter
	if err := json.Unmarshal(raw, &letter); err != nil {
		http.Error(w, "bad json", http.StatusUnprocessableEntity)
		return
	}
	out, _ := json.Marshal(letter)
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(http.StatusCreated)
	_, _ = w.Write(out)
}

func showLetter(w http.ResponseWriter, _ *http.Request, ps httprouter.Params) {
	_ = json.NewEncoder(w).Encode(&Letter{ID: ps.ByName("letterId")})
}

func flights(w http.ResponseWriter, r *http.Request) {
	params := httprouter.ParamsFromContext(r.Context())
	_, _ = io.WriteString(w, params.ByName("ring"))
}

func requireLogin(next httprouter.Handle) httprouter.Handle {
	return func(w http.ResponseWriter, r *http.Request, ps httprouter.Params) {
		user, password, ok := r.BasicAuth()
		if (!ok || user != "keeper" || password != "letmein") && r.Header.Get("Authorization") != "Bearer letmein" {
			w.Header().Set("WWW-Authenticate", "Basic realm=pigeons")
			http.Error(w, "login needed", http.StatusUnauthorized)
			return
		}
		next(w, r, ps)
	}
}
