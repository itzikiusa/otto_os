package handler

import (
	"context"

	"github.com/cloudwego/hertz/pkg/app"
	"github.com/cloudwego/hertz/pkg/common/utils"
	"github.com/cloudwego/hertz/pkg/protocol/consts"
)

type Show struct {
	ID      int64    `json:"id"`
	Title   string   `json:"title"`
	Minutes int32    `json:"minutes"`
	Guests  []string `json:"guests,omitempty"`
}

type CreateShowReq struct {
	Title   string `json:"title" vd:"len($)>0"`
	Minutes int32  `json:"minutes"`
	Lang    string `query:"lang"`
	Trace   string `header:"X-Trace-Id"`
}

type UpdateShowReq struct {
	ShowID int64  `path:"showID"`
	Title  string `form:"title" json:"title"`
}

func Ping(_ context.Context, c *app.RequestContext) {
	c.JSON(consts.StatusOK, utils.H{"message": "pong"})
}

func ListShows(_ context.Context, c *app.RequestContext) {
	day := c.Query("day")
	page := c.DefaultQuery("page", "1")
	theme := c.Cookie("theme")
	c.Response.Header.Set("X-Info", day+page+string(theme))
	c.JSON(consts.StatusOK, []Show{{ID: 1, Title: "Moon", Minutes: 40, Guests: []string{"Ada"}}})
}

func CreateShow(_ context.Context, c *app.RequestContext) {
	var req CreateShowReq
	if err := c.BindAndValidate(&req); err != nil {
		c.JSON(consts.StatusBadRequest, utils.H{"error": err.Error()})
		return
	}
	c.Header("X-Info", req.Lang+req.Trace)
	c.JSON(consts.StatusCreated, Show{Title: req.Title, Minutes: req.Minutes})
}

func GetShow(_ context.Context, c *app.RequestContext) {
	if c.Param("showID") == "0" {
		c.String(consts.StatusNotFound, "no such show")
		return
	}
	c.JSON(consts.StatusOK, &Show{ID: 1})
}

func UpdateShow(_ context.Context, c *app.RequestContext) {
	req := new(UpdateShowReq)
	if err := c.Bind(req); err != nil {
		c.AbortWithStatus(consts.StatusBadRequest)
		return
	}
	c.JSON(consts.StatusOK, Show{ID: req.ShowID, Title: req.Title})
}

func RenameShow(_ context.Context, c *app.RequestContext) {
	c.String(consts.StatusAccepted, c.PostForm("title"))
}

func UploadPoster(_ context.Context, c *app.RequestContext) {
	file, err := c.FormFile("poster")
	if err != nil {
		c.String(consts.StatusBadRequest, err.Error())
		return
	}
	c.String(consts.StatusCreated, file.Filename)
}
