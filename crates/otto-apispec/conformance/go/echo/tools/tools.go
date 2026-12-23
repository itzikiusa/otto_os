package tools

import (
	"net/http"
	"strconv"

	"github.com/labstack/echo/v5"
)

// Tool is something that can be borrowed.
type Tool struct {
	ID     int      `json:"id"`
	Name   string   `json:"name" validate:"required"`
	Weight *float64 `json:"weight"`
	Tags   []string `json:"tags"`
}

type listQuery struct {
	Tag   string `query:"tag"`
	Page  int    `query:"page"`
	Trace string `header:"X-Trace-Id"`
}

type updateRequest struct {
	ID   int    `param:"id"`
	Name string `json:"name" form:"name"`
}

type Handler struct{}

const one = "/:id"

// Register adds the tool routes to g.
func (h *Handler) Register(g *echo.Group) {
	g.GET("", h.list)
	g.POST("", h.create)
	g.GET(one, h.show)
	g.PUT(one, h.update)
	g.DELETE(one, h.remove)
	g.GET(one+"/manual", func(c *echo.Context) error { return c.Attachment("public/robots.txt", "manual.txt") })
}

func (h *Handler) list(c *echo.Context) error {
	var q listQuery
	if err := c.Bind(&q); err != nil {
		return err
	}
	sort := c.QueryParam("sort")
	c.Response().Header().Set("X-Query", q.Tag+q.Trace+sort)
	return c.JSON(http.StatusOK, []Tool{{ID: q.Page, Name: "saw", Tags: []string{"wood"}}})
}

func (h *Handler) create(c *echo.Context) error {
	tool := new(Tool)
	if err := c.Bind(tool); err != nil {
		return c.JSON(http.StatusBadRequest, map[string]string{"error": err.Error()})
	}
	return c.JSON(http.StatusCreated, tool)
}

func (h *Handler) show(c *echo.Context) error {
	id, err := strconv.Atoi(c.Param("id"))
	if err != nil {
		return echo.ErrBadRequest
	}
	if id == 0 {
		return echo.ErrNotFound
	}
	return c.JSON(http.StatusOK, Tool{ID: id})
}

func (h *Handler) update(c *echo.Context) error {
	var in updateRequest
	if err := c.Bind(&in); err != nil {
		return err
	}
	return c.JSON(http.StatusOK, Tool{ID: in.ID, Name: in.Name})
}

func (h *Handler) remove(c *echo.Context) error { return c.NoContent(http.StatusNoContent) }
