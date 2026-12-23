package bakery

import (
	"encoding/json"
	"net/http"

	"github.com/gorilla/mux"
)

type Order struct {
	ID    int64  `json:"id"`
	Buyer string `json:"buyer"`
	Lines []Line `json:"lines"`
}

type Line struct {
	Recipe string `json:"recipe"`
	Count  int    `json:"count"`
}

func registerOrders(r *mux.Router) {
	r.HandleFunc("", listOrders).Methods("GET")
	r.HandleFunc("", createOrder).Methods("POST")
	r.HandleFunc("/{id:[0-9]+}", showOrder).Methods("GET").Name("order")
	r.HandleFunc("/{id:[0-9]+}", ok).Methods("DELETE")
}

func listOrders(w http.ResponseWriter, r *http.Request) {
	state := r.URL.Query().Get("state")
	w.Header().Set("X-State", state)
	respond(w, http.StatusOK, []Order{{ID: 1, Buyer: "Ann", Lines: []Line{{Recipe: "rye", Count: 2}}}})
}

func createOrder(w http.ResponseWriter, r *http.Request) {
	var o Order
	body := json.NewDecoder(r.Body)
	if err := body.Decode(&o); err != nil {
		respond(w, http.StatusBadRequest, map[string]string{"error": err.Error()})
		return
	}
	respond(w, http.StatusCreated, o)
}

func showOrder(w http.ResponseWriter, r *http.Request) {
	vars := mux.Vars(r)
	if vars["id"] == "0" {
		respond(w, http.StatusNotFound, nil)
		return
	}
	respond(w, http.StatusOK, Order{ID: 1, Lines: []Line{{Recipe: "rye", Count: 2}}})
}
