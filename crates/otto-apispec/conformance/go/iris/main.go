package main

import "example.test/campsite/web"

func main() { _ = web.New().Listen("127.0.0.1:0") }
