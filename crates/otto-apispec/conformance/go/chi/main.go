package main

import (
	"log"
	"net/http"

	"example.test/observatory/api"
)

func main() { log.Fatal(http.ListenAndServe("127.0.0.1:0", api.Router())) }
