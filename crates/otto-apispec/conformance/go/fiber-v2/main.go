package main

import (
	"log"

	"example.test/skilift/internal/server"
)

func main() {
	log.Fatal(server.New().Listen("127.0.0.1:0"))
}
