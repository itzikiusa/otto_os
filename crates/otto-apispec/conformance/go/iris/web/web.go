package web

import (
	"os"

	"github.com/kataras/iris/v12"
	"github.com/kataras/iris/v12/mvc"

	"example.test/campsite/web/controllers"
)

const tents = "/tents"

func New() *iris.Application {
	app := iris.New()
	app.Logger().SetLevel("disable")

	app.Get("/", func(ctx iris.Context) { ctx.HTML("<h1>camp</h1>") })
	app.Handle("GET", "/status", status)
	app.Head("/probe", none)
	app.Options("/probe", none)
	app.Trace("/trace", none)
	app.Any("/echo", none)
	app.HandleMany("GET POST", "/fire /campfire", none)
	app.HandleDir("/maps", iris.Dir("./public"))

	// Typed parameters, a macro function, a path parameter and a wildcard.
	app.Get("/guests/{guestID:uint64 min(1)}", none)
	app.Get("/files/{name:file}", none)
	app.Get("/archive/{rest:path}", none)
	app.Get("/seasons/{year:int range(1990,2090) else 400}/{name:string regexp(^[a-z]+$)}", none)

	api := app.Party("/api", func(ctx iris.Context) { ctx.Next() })
	api.PartyFunc(tents, func(p iris.Party) {
		p.Get("/", listTents)
		p.Post("/", createTent)
		p.Get("/{tentID:int}", showTent)
		p.Put("/{tentID:int}", login, updateTent)
		p.Delete("/{tentID:int}", login, none)
	})
	staff := api.Party("/staff", login)
	staff.Get("/rota", none)

	mvc.Configure(app.Party("/bookings"), func(m *mvc.Application) {
		m.Handle(new(controllers.BookingController))
	})

	app.Post(os.Getenv("APP_HOOK_PATH"), none)
	app.OnErrorCode(iris.StatusNotFound, func(ctx iris.Context) { ctx.WriteString("lost?") })
	return app
}
