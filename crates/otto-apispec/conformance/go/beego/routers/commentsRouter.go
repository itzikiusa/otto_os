package routers

import (
	beego "github.com/beego/beego/v2/server/web"
	"github.com/beego/beego/v2/server/web/context/param"
)

func init() {

	beego.GlobalControllerRouter["beego-clinic/controllers:DrugController"] = append(beego.GlobalControllerRouter["beego-clinic/controllers:DrugController"],
		beego.ControllerComments{
			Method:           "GetAll",
			Router:           `/`,
			AllowHTTPMethods: []string{"get"},
			MethodParams:     param.Make(),
			Filters:          nil,
			Params:           nil})

	beego.GlobalControllerRouter["beego-clinic/controllers:DrugController"] = append(beego.GlobalControllerRouter["beego-clinic/controllers:DrugController"],
		beego.ControllerComments{
			Method:           "GetOne",
			Router:           `/:code`,
			AllowHTTPMethods: []string{"get"},
			MethodParams:     param.Make(),
			Filters:          nil,
			Params:           nil})

	beego.GlobalControllerRouter["beego-clinic/controllers:DrugController"] = append(beego.GlobalControllerRouter["beego-clinic/controllers:DrugController"],
		beego.ControllerComments{
			Method:           "Order",
			Router:           `/:code/order`,
			AllowHTTPMethods: []string{"post", "put"},
			MethodParams:     param.Make(),
			Filters:          nil,
			Params:           nil})

}
