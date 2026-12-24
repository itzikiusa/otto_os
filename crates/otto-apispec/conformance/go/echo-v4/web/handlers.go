package web

import (
	"net/http"

	"github.com/labstack/echo/v4"
	"github.com/labstack/echo/v4/middleware"
)

type profile struct {
	Name  string            `json:"name"`
	Links map[string]string `json:"links,omitempty"`
}

var keyAuth = middleware.KeyAuthConfig{
	KeyLookup: "header:X-Api-Key",
	ErrorHandler: func(err error, c echo.Context) error { return echo.ErrUnauthorized },
	Validator: func(key string, c echo.Context) (bool, error) {
		return key == "letmein", nil
	},
}

func ok(c echo.Context) error { return c.NoContent(http.StatusOK) }

func audit(next echo.HandlerFunc) echo.HandlerFunc {
	return func(c echo.Context) error { return next(c) }
}

func me(c echo.Context) error {
	if cookie, err := c.Cookie("theme"); err == nil {
		c.Response().Header().Set("X-Theme", cookie.Value)
	}
	return c.JSONPretty(http.StatusOK, profile{Name: "Ada"}, "  ")
}

func avatar(c echo.Context) error {
	file, err := c.FormFile("avatar")
	if err != nil {
		return echo.NewHTTPError(http.StatusBadRequest, "avatar is missing")
	}
	return c.JSON(http.StatusCreated, map[string]any{"name": file.Filename, "note": c.FormValue("note")})
}
