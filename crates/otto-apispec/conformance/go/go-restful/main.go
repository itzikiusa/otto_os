package main

import (
	"log"
	"net/http"

	"example.test/vinylstore/store"
)

func main() { log.Fatal(http.ListenAndServe("127.0.0.1:0", store.Container())) }
