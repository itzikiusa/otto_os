package controllers

import (
	"encoding/json"

	"github.com/beego/beego/v2/server/web"
	"github.com/beego/beego/v2/server/web/context"
)

type Patient struct {
	Id    int    `json:"id"`
	Name  string `json:"name"`
	Notes []Note `json:"notes"`
}

type Note struct {
	Text string `json:"text"`
}

type HomeController struct{ web.Controller }

func (c *HomeController) Get() { c.Ctx.WriteString("clinic") }

func (c *HomeController) Post() { c.Ctx.Output.SetStatus(202) }

type PatientController struct{ web.Controller }

func (c *PatientController) List() {
	page, _ := c.GetInt("page", 1)
	c.Data["json"] = map[string]any{"page": page, "items": []Patient{{Id: 1, Name: "Ann", Notes: []Note{{Text: "well"}}}}}
	c.ServeJSON()
}

func (c *PatientController) Create() {
	var p Patient
	if err := json.Unmarshal(c.Ctx.Input.RequestBody, &p); err != nil {
		c.CustomAbort(400, "bad json")
	}
	c.Ctx.Output.SetStatus(201)
	c.Data["json"] = p
	c.ServeJSON()
}

func (c *PatientController) Show() {
	c.Data["json"] = &Patient{Name: c.Ctx.Input.Param(":id")}
	c.ServeJSON()
}

func (c *PatientController) Update() {
	p := Patient{}
	if err := c.BindJSON(&p); err != nil {
		c.Abort("400")
	}
	_ = c.JSONResp(p)
}

func (c *PatientController) Remove() { c.Ctx.Output.SetStatus(204) }

func (c *PatientController) Notes() { c.Ctx.WriteString(c.GetString(":name")) }

func (c *PatientController) Echo() { c.Ctx.WriteString(c.Ctx.Input.Method()) }

func (c PatientController) Room() { c.Ctx.WriteString(c.Ctx.Input.Param(":room")) }

// Token is the login filter of /v1.
func Token(ctx *context.Context) {
	if ctx.Input.Header("Authorization") != "Bearer letmein" {
		ctx.Output.Header("WWW-Authenticate", "Bearer")
		ctx.Output.SetStatus(401)
		_ = ctx.Output.Body([]byte("login needed"))
	}
}
