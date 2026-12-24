package main

import (
	"log"
	"net/http"

	"example.test/aquarium/api"
)

func main() {
	router, _ := api.New()
	log.Fatal(http.ListenAndServe("127.0.0.1:0", router))
}
