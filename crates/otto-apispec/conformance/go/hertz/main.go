package main

import "example.test/planetarium/biz/router"

func main() { router.NewServer("127.0.0.1:0").Spin() }
