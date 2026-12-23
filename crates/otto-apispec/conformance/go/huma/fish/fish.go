package fish

import (
	"context"
	"net/http"
	"time"

	"github.com/danielgtaylor/huma/v2"
)

type Fish struct {
	ID     int64     `json:"id" readOnly:"true"`
	Name   string    `json:"name" minLength:"1" maxLength:"40"`
	Colour *string   `json:"colour,omitempty"`
	Since  time.Time `json:"since"`
	Tags   []string  `json:"tags,omitempty" maxItems:"5"`
}

type listInput struct {
	Colour  string   `query:"colour" enum:"red,blue" doc:"Only this colour"`
	Limit   int      `query:"limit" default:"20" minimum:"1" maximum:"100"`
	Tags    []string `query:"tags,explode"`
	TraceID string   `header:"X-Trace-Id"`
	Theme   string   `cookie:"theme"`
}

type listOutput struct {
	Total int `header:"X-Total"`
	Body  []Fish
}

type oneOutput struct{ Body Fish }

type photoInput struct {
	ID      int64 `path:"id"`
	RawBody huma.MultipartFormFiles[struct {
		Photo   huma.FormFile `form:"photo" contentType:"image/png" required:"true"`
		Caption string        `form:"caption"`
	}]
}

// Register adds the fish operations to any API or group.
func Register(api huma.API) {
	huma.Get(api, "/fish", list)
	huma.Post(api, "/fish", create, func(o *huma.Operation) { o.DefaultStatus = http.StatusCreated })
	huma.Get(api, "/fish/{id}", get)
	huma.Patch(api, "/fish/{id}", rename)
	huma.Delete(api, "/fish/{id}", remove)
	huma.Post(api, "/fish/{id}/photo", photo)
}

func list(context.Context, *listInput) (*listOutput, error) { return &listOutput{Body: []Fish{}}, nil }

func create(_ context.Context, in *struct{ Body Fish }) (*oneOutput, error) {
	return &oneOutput{Body: in.Body}, nil
}

func get(_ context.Context, in *struct {
	ID int64 `path:"id"`
}) (*oneOutput, error) {
	if in.ID == 0 {
		return nil, huma.Error404NotFound("no such fish")
	}
	return &oneOutput{Body: Fish{ID: in.ID, Name: "Bubbles"}}, nil
}

func rename(_ context.Context, in *struct {
	ID   int64 `path:"id"`
	Body struct {
		Name string `json:"name"`
	} `required:"true"`
}) (*oneOutput, error) {
	return &oneOutput{Body: Fish{ID: in.ID, Name: in.Body.Name}}, nil
}

func remove(context.Context, *struct {
	ID int64 `path:"id"`
}) (*struct{}, error) {
	return nil, nil
}

func photo(context.Context, *photoInput) (*struct{}, error) { return nil, nil }
