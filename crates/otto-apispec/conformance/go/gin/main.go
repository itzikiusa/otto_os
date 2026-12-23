package main

import (
	"log"

	"example.test/bookbarn/server"
)

func main() {
	if err := server.New().Run("127.0.0.1:0"); err != nil {
		log.Fatal(err)
	}
}
