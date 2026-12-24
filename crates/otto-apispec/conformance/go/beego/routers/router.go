package routers

import (
	"os"

	"github.com/beego/beego/v2/server/web"
	"github.com/beego/beego/v2/server/web/context"

	"beego-clinic/controllers"
)

func init() {
	// The method name of the controller follows the HTTP method.
	web.Router("/", &controllers.HomeController{})
	// Explicit mapping, several methods, "*" for all.
	web.Router("/patients", &controllers.PatientController{}, "get:List;post:Create")
	web.Router("/patients/:id([0-9]+)", &controllers.PatientController{}, "get:Show;put,patch:Update;delete:Remove")
	web.Router("/visits/:id:int/notes/:name:string", &controllers.PatientController{}, "get:Notes")
	web.Router("/any", &controllers.PatientController{}, "*:Echo")
	web.CtrlGet("/rooms/:room", controllers.PatientController.Room)

	web.Get("/health", func(ctx *context.Context) { ctx.WriteString("ok") })
	web.Post("/intake", func(ctx *context.Context) { ctx.Output.SetStatus(201) })
	web.Any("/echo", func(ctx *context.Context) { ctx.WriteString(ctx.Input.Method()) })
	web.Get("/files/*", func(ctx *context.Context) { ctx.WriteString(ctx.Input.Param(":splat")) })
	web.Get("/scans/*.*", func(ctx *context.Context) { ctx.WriteString(ctx.Input.Param(":path") + ctx.Input.Param(":ext")) })
	web.Post(os.Getenv("APP_HOOK_PATH"), func(ctx *context.Context) { ctx.Output.SetStatus(204) })

	web.AutoRouter(&controllers.ReportController{})

	ns := web.NewNamespace("/v1",
		web.NSBefore(controllers.Token),
		web.NSGet("/me", func(ctx *context.Context) { ctx.Output.JSON(map[string]string{"name": "Ada"}, false, false) }),
		web.NSRouter("/wards", &controllers.WardController{}, "get:List"),
		web.NSNamespace("/doctors",
			web.NSRouter("/:doctorId", &controllers.WardController{}, "get:Doctor"),
		),
		web.NSNamespace("/drugs", web.NSInclude(&controllers.DrugController{})),
	)
	web.AddNamespace(ns)
}
