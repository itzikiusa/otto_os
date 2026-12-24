package controllers

import "github.com/beego/beego/v2/server/web"

type WardController struct{ web.Controller }

func (c *WardController) List() { c.Ctx.WriteString("[]") }

func (c *WardController) Doctor() { c.Ctx.WriteString(c.Ctx.Input.Param(":doctorId")) }

// ReportController is reached through AutoRouter: /report/<method>.
type ReportController struct{ web.Controller }

func (c *ReportController) Daily() { c.Ctx.WriteString("daily") }

func (c *ReportController) Yearly() { c.Ctx.WriteString("yearly") }
