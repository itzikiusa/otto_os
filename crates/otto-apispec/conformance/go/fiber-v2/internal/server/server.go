package server

import (
	"os"

	"github.com/gofiber/fiber/v2"
	"github.com/gofiber/fiber/v2/middleware/basicauth"

	"example.test/skilift/internal/lifts"
)

const (
	base   = "/api"
	status = base + "/status"
)

// New returns the application with every route registered.
func New() *fiber.App {
	app := fiber.New()

	app.Get("/", func(c *fiber.Ctx) error { return c.SendString("ski") }).Name("home")
	app.Get(status, func(c *fiber.Ctx) error { return c.JSON(fiber.Map{"open": true}) })
	app.Head("/probe", done)
	app.Options("/probe", done)
	app.Trace("/trace", done)
	app.Connect("/tunnel", done)
	app.All("/echo", done)
	app.Add(fiber.MethodPut, "/weather", done)
	app.Static("/slides", "public")

	// Path parameters: optional, greedy, separated in one segment, with constraints, escaped.
	app.Get("/passes/:pass?", done)
	app.Get("/files/*", func(c *fiber.Ctx) error { return c.SendString(c.Params("*")) })
	app.Get("/tracks/+", done)
	app.Get("/routes/:from-:to", done)
	app.Get("/maps/:name.:ext", done)
	app.Get("/seasons/:year<int;min(1950)>", done)
	app.Get("/v1/resource\\:verb", done)

	api := app.Group(base, func(c *fiber.Ctx) error { return c.Next() })
	v1 := api.Group("/v1")
	lifts.Mount(v1)

	staff := v1.Group("/staff", basicauth.New(basicauth.Config{Users: map[string]string{"boss": "letmein"}}))
	staff.Get("/", done)
	staff.Post("/:id/shifts", done)

	app.Route("/events", func(r fiber.Router) {
		r.Get("/", done)
		r.Delete("/:eventID", token, done)
	}, "events.")

	shop := fiber.New()
	shop.Get("/items", done)
	shop.Post("/items/:sku/buy", done)
	app.Mount("/shop", shop)

	for _, zone := range []string{"north", "south"} {
		app.Get("/zones/"+zone, done)
	}
	app.Post(os.Getenv("APP_HOOK_PATH"), done)

	app.Use(func(c *fiber.Ctx) error { return c.SendStatus(fiber.StatusNotFound) })
	return app
}

func done(c *fiber.Ctx) error { return c.SendStatus(fiber.StatusOK) }

func token(c *fiber.Ctx) error {
	if c.Get(fiber.HeaderAuthorization) != "Bearer letmein" {
		c.Set(fiber.HeaderWWWAuthenticate, "Bearer")
		return c.Status(fiber.StatusUnauthorized).JSON(fiber.Map{"error": "login needed"})
	}
	return c.Next()
}
