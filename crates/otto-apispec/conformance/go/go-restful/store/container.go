package store

import (
	"io"
	"net/http"
	"os"

	restfulspec "github.com/emicklei/go-restful-openapi/v2"
	restful "github.com/emicklei/go-restful/v3"
)

const ordersRoot = "/v2/orders"

// Container holds every web service.
func Container() *restful.Container {
	c := restful.NewContainer()
	c.Router(restful.CurlyRouter{})
	c.Add(NewRecordResource().WebService())
	c.Add(orders())
	c.Add(plain())
	c.Add(restfulspec.NewOpenAPIService(Spec(c)))
	return c
}

// Spec is the configuration of the OpenAPI document.
func Spec(c *restful.Container) restfulspec.Config {
	return restfulspec.Config{WebServices: c.RegisteredWebServices(), APIPath: "/apidocs.json"}
}

func orders() *restful.WebService {
	ws := new(restful.WebService)
	ws.Path(ordersRoot).ApiVersion("2").Consumes("application/x-www-form-urlencoded").Produces(restful.MIME_JSON)
	ws.Route(ws.POST("").To(placeOrder).
		Param(ws.FormParameter("record", "which record").DataType("string").Required(true)).
		Param(ws.FormParameter("copies", "how many").DataType("integer")).
		Returns(http.StatusCreated, "Created", Order{}))
	ws.Route(ws.GET("/{order-id:[0-9]+}").To(showOrder).
		Param(ws.PathParameter("order-id", "number of the order").DataType("integer")).
		Writes(Order{}))
	return ws
}

func plain() *restful.WebService {
	ws := new(restful.WebService)
	ws.Path("/")
	ws.Route(ws.GET("/hello").To(func(_ *restful.Request, resp *restful.Response) { _, _ = io.WriteString(resp, "world") }))
	ws.Route(ws.HEAD("/hello").To(empty))
	ws.Route(ws.OPTIONS("/hello").To(empty))
	ws.Route(ws.PATCH("/hello/{name}").To(empty))
	ws.Route(ws.Method("PURGE").Path("/cache").To(empty))
	ws.Route(ws.GET("/covers/{subpath:*}").To(cover))
	for _, side := range []string{"a", "b"} {
		ws.Route(ws.GET("/sides/" + side).To(empty))
	}
	ws.Route(ws.POST(os.Getenv("APP_HOOK_PATH")).To(empty))
	return ws
}

func empty(_ *restful.Request, resp *restful.Response) { resp.WriteHeader(http.StatusNoContent) }

func cover(req *restful.Request, resp *restful.Response) {
	_, _ = io.WriteString(resp, req.PathParameter("subpath"))
}
