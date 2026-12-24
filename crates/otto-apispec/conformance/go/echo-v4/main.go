package main

import (
	"log"

	"example.test/toolshed/web"
)

func main() {
	if err := web.New().Start("127.0.0.1:0"); err != nil {
		log.Fatal(err)
	}
}
