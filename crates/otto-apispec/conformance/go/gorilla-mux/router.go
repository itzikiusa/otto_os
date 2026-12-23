package bakery

import (
	"net/http"
	"os"

	"github.com/gorilla/mux"
)

// Route is one row of the table below.
type Route struct {
	Name        string
	Method      string
	Pattern     string
	HandlerFunc http.HandlerFunc
}

type Routes []Route

var routes = Routes{
	Route{"Index", "GET", "/", ok},
	Route{"RecipeIndex", "GET", "/recipes", listRecipes},
	Route{
		"RecipeShow",
		"GET",
		"/recipes/{recipeId}",
		showRecipe,
	},
}

const orders = "/orders"

// NewRouter registers everything.
func NewRouter() *mux.Router {
	r := mux.NewRouter().StrictSlash(true)
	for _, route := range routes {
		var handler http.Handler = route.HandlerFunc
		r.Methods(route.Method).Path(route.Pattern).Name(route.Name).Handler(handler)
	}

	r.HandleFunc("/echo", ok)
	r.HandleFunc("/probe", ok).Methods(http.MethodHead, http.MethodOptions)
	r.Handle("/ovens/{ovenId:[0-9]+}/temperature", http.HandlerFunc(ok)).Methods("PUT", "PATCH")
	r.HandleFunc("/search", ok).Methods("GET").Queries("q", "{q}", "page", "{page:[0-9]+}")
	r.HandleFunc("/upload", upload).Methods("POST").Headers("X-Bakery", "yes")
	r.HandleFunc("/files/{path:.*}", ok).Methods("GET")
	r.Path("/menu").Methods("GET").Schemes("http").HandlerFunc(ok)
	r.NewRoute().Path("/menu/today").HandlerFunc(ok).Methods("GET")
	r.PathPrefix("/pictures/").Handler(http.StripPrefix("/pictures/", http.FileServer(http.Dir("public"))))

	api := r.PathPrefix("/api").Subrouter()
	v1 := api.PathPrefix("/v1").Subrouter()
	v1.Use(requireLogin)
	registerOrders(v1.PathPrefix(orders).Subrouter())
	v1.HandleFunc("/staff", ok).Methods("GET")

	shop := r.Host("shop.bakery.test").Subrouter()
	shop.HandleFunc("/basket", ok).Methods("GET")

	r.HandleFunc(os.Getenv("APP_HOOK_PATH"), ok).Methods("POST")
	r.NotFoundHandler = http.HandlerFunc(http.NotFound)
	return r
}
