package lifts

import (
	"errors"

	"github.com/gofiber/fiber/v2"
)

type Lift struct {
	ID     uint   `json:"id"`
	Name   string `json:"name"`
	Seats  int    `json:"seats"`
	Closed bool   `json:"closed,omitempty"`
}

type newLift struct {
	Name  string `json:"name" form:"name"`
	Seats int    `json:"seats" form:"seats"`
}

type filter struct {
	Open bool `query:"open"`
	Page int  `query:"page"`
}

var errMissing = errors.New("no such lift")

// Mount registers the lift routes on r.
func Mount(r fiber.Router) {
	g := r.Group("/lifts")
	g.Get("/", list)
	g.Post("/", create)
	g.Get("/:liftID", show)
	g.Patch("/:liftID/name", rename)
	g.Post("/:liftID/photo", photo)
}

func list(c *fiber.Ctx) error {
	var f filter
	if err := c.QueryParser(&f); err != nil {
		return fiber.ErrBadRequest
	}
	c.Set("X-Theme", c.Cookies("theme", "light"))
	return c.JSON([]Lift{{ID: 1, Name: "T-bar", Seats: f.Page, Closed: !f.Open}})
}

func create(c *fiber.Ctx) error {
	in := new(newLift)
	if err := c.BodyParser(in); err != nil {
		return c.Status(fiber.StatusBadRequest).JSON(fiber.Map{"error": err.Error()})
	}
	return c.Status(fiber.StatusCreated).JSON(Lift{ID: 1, Name: in.Name, Seats: in.Seats})
}

func show(c *fiber.Ctx) error {
	if c.Params("liftID") == "0" {
		return fiber.NewError(fiber.StatusNotFound, errMissing.Error())
	}
	return c.JSON(Lift{ID: 1})
}

func rename(c *fiber.Ctx) error {
	name := c.FormValue("name")
	lang := c.Query("lang", "en")
	return c.JSON(Lift{Name: name + lang})
}

func photo(c *fiber.Ctx) error {
	file, err := c.FormFile("photo")
	if err != nil {
		return err
	}
	return c.Status(fiber.StatusCreated).SendString(file.Filename)
}
