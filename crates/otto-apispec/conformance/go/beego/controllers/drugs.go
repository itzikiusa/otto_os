package controllers

import "github.com/beego/beego/v2/server/web"

// DrugController is registered through comments.
type DrugController struct{ web.Controller }

type Drug struct {
	Code string `json:"code"`
}

// GetAll lists every drug.
// @Title GetAll
// @Description all drugs
// @Param	letter	query	string	false	"first letter"
// @Success 200 {object} controllers.Drug
// @router / [get]
func (c *DrugController) GetAll() { c.Ctx.WriteString("[]") }

// GetOne shows a drug.
// @Param	code	path	string	true	"code of the drug"
// @Success 200 {object} controllers.Drug
// @Failure 404 no such drug
// @router /:code [get]
func (c *DrugController) GetOne() { c.Ctx.WriteString(c.Ctx.Input.Param(":code")) }

// Order orders a drug.
// @router /:code/order [post,put]
func (c *DrugController) Order() { c.Ctx.Output.SetStatus(202) }
