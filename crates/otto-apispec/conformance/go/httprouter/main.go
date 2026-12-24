package main

import (
	"log"
	"net/http"

	"example.test/pigeonpost/handlers"
)

func main() { log.Fatal(http.ListenAndServe("127.0.0.1:0", handlers.Routes())) }
