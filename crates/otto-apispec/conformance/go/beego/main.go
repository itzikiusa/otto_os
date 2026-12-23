package main

import (
	"github.com/beego/beego/v2/server/web"

	_ "beego-clinic/routers"
)

func main() {
	web.Run("127.0.0.1:0")
}
