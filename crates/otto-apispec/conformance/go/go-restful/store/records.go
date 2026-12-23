package store

import (
	"net/http"
	"strconv"

	restfulspec "github.com/emicklei/go-restful-openapi/v2"
	restful "github.com/emicklei/go-restful/v3"
)

type Record struct {
	ID     string  `json:"id" description:"identifier of the record"`
	Title  string  `json:"title"`
	Year   int     `json:"year" default:"1970"`
	Tracks []Track `json:"tracks"`
}

type Track struct {
	No    int    `json:"no"`
	Title string `json:"title"`
}

type Order struct {
	Number int    `json:"number"`
	Record string `json:"record"`
}

// RecordResource is the REST layer of the records.
type RecordResource struct{ records map[string]Record }

func NewRecordResource() RecordResource { return RecordResource{records: map[string]Record{}} }

// WebService creates a new service that handles the records.
func (r RecordResource) WebService() *restful.WebService {
	ws := new(restful.WebService)
	ws.
		Path("/records").
		Consumes(restful.MIME_JSON, restful.MIME_XML).
		Produces(restful.MIME_JSON, restful.MIME_XML)

	tags := []string{"records"}

	ws.Route(ws.GET("/").To(r.findAll).
		Doc("get all records").
		Metadata(restfulspec.KeyOpenAPITags, tags).
		Param(ws.QueryParameter("genre", "only this genre").DataType("string")).
		Param(ws.QueryParameter("limit", "how many").DataType("integer").DefaultValue("20")).
		Param(ws.HeaderParameter("X-Trace-Id", "trace")).
		Writes([]Record{}).
		Returns(200, "OK", []Record{}))

	ws.Route(ws.GET("/{record-id}").To(r.find).
		Doc("get a record").
		Param(ws.PathParameter("record-id", "identifier of the record").DataType("string")).
		Metadata(restfulspec.KeyOpenAPITags, tags).
		Writes(Record{}).
		Returns(200, "OK", Record{}).
		Returns(404, "Not Found", nil))

	ws.Route(ws.PUT("/{record-id}").To(r.update).
		Param(ws.PathParameter("record-id", "identifier of the record").DataType("string")).
		Metadata(restfulspec.KeyOpenAPITags, tags).
		Reads(Record{}))

	ws.Route(ws.POST("").Filter(login).To(r.create).
		Metadata(restfulspec.KeyOpenAPITags, tags).
		Reads(Record{}).
		Returns(201, "Created", Record{}))

	ws.Route(ws.DELETE("/{record-id}").Filter(login).To(r.remove).
		Metadata(restfulspec.KeyOpenAPITags, tags).
		Param(ws.PathParameter("record-id", "identifier of the record").DataType("string")))

	return ws
}

func (r RecordResource) findAll(req *restful.Request, resp *restful.Response) {
	limit, _ := strconv.Atoi(req.QueryParameter("limit"))
	_ = resp.WriteEntity([]Record{{ID: req.QueryParameter("genre"), Year: limit, Tracks: []Track{{No: 1}}}})
}

func (r RecordResource) find(req *restful.Request, resp *restful.Response) {
	id := req.PathParameter("record-id")
	if id == "0" {
		_ = resp.WriteErrorString(http.StatusNotFound, "Record could not be found.")
		return
	}
	_ = resp.WriteEntity(Record{ID: id, Tracks: []Track{{No: 1}}})
}

func (r RecordResource) update(req *restful.Request, resp *restful.Response) {
	record := new(Record)
	if err := req.ReadEntity(&record); err != nil {
		_ = resp.WriteError(http.StatusBadRequest, err)
		return
	}
	_ = resp.WriteEntity(record)
}

func (r RecordResource) create(req *restful.Request, resp *restful.Response) {
	record := Record{}
	if err := req.ReadEntity(&record); err != nil {
		_ = resp.WriteError(http.StatusBadRequest, err)
		return
	}
	_ = resp.WriteHeaderAndEntity(http.StatusCreated, record)
}

func (r RecordResource) remove(_ *restful.Request, resp *restful.Response) {
	resp.WriteHeader(http.StatusNoContent)
}

func placeOrder(req *restful.Request, resp *restful.Response) {
	record, err := req.BodyParameter("record")
	if err != nil {
		_ = resp.WriteError(http.StatusBadRequest, err)
		return
	}
	copies, _ := req.BodyParameter("copies")
	number, _ := strconv.Atoi(copies)
	_ = resp.WriteHeaderAndJson(http.StatusCreated, Order{Number: number, Record: record}, restful.MIME_JSON)
}

func showOrder(req *restful.Request, resp *restful.Response) {
	number, _ := strconv.Atoi(req.PathParameter("order-id"))
	_ = resp.WriteAsJson(Order{Number: number})
}

func login(req *restful.Request, resp *restful.Response, chain *restful.FilterChain) {
	user, password, ok := req.Request.BasicAuth()
	if !ok || user != "boss" || password != "letmein" {
		resp.AddHeader("WWW-Authenticate", "Basic realm=Vinyl")
		_ = resp.WriteErrorString(http.StatusUnauthorized, "401: Not Authorized")
		return
	}
	chain.ProcessFilter(req, resp)
}
