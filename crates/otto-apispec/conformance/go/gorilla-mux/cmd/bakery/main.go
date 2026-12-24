package main

import (
	"log"
	"net/http"

	"example.test/bakery"
)

func main() { log.Fatal(http.ListenAndServe("127.0.0.1:0", bakery.NewRouter())) }
