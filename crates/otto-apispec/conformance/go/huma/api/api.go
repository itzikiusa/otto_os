package api

import (
	"context"
	"net/http"
	"os"

	"github.com/danielgtaylor/huma/v2"
	"github.com/danielgtaylor/huma/v2/adapters/humachi"
	"github.com/go-chi/chi/v5"

	"example.test/aquarium/fish"
)

const v1 = "/v1"

// New builds the router and the API on top of it.
func New() (*chi.Mux, huma.API) {
	router := chi.NewMux()
	config := huma.DefaultConfig("Aquarium", "2.0.0")
	config.Components.SecuritySchemes = map[string]*huma.SecurityScheme{
		"bearer": {Type: "http", Scheme: "bearer"},
	}
	api := humachi.New(router, config)
	api.UseMiddleware(login(api))

	huma.Get(api, "/status", status)
	huma.Register(api, huma.Operation{
		OperationID:   "feed-tank",
		Method:        http.MethodPost,
		Path:          "/tanks/{tank-id}/feed",
		Summary:       "Feed a tank",
		Tags:          []string{"tanks"},
		DefaultStatus: http.StatusAccepted,
		Errors:        []int{http.StatusNotFound, http.StatusConflict},
		Security:      []map[string][]string{{"bearer": {}}},
	}, feed)
	huma.Head(api, "/tanks/{tank-id}", nothing)

	group := huma.NewGroup(api, v1)
	fish.Register(group)

	staff := huma.NewGroup(huma.NewGroup(api, v1), "/staff", "/crew")
	staff.UseSimpleModifier(func(op *huma.Operation) { op.Tags = append(op.Tags, "staff") })
	huma.Get(staff, "/{name}", func(_ context.Context, in *struct {
		Name string `path:"name" maxLength:"30"`
	}) (*struct{ Body []string }, error) {
		return &struct{ Body []string }{Body: []string{in.Name}}, nil
	})

	huma.AutoRegister(api, new(Tickets))
	huma.Post(api, os.Getenv("APP_HOOK_PATH"), nothing)

	// A route of the router below; it is not in the OpenAPI document.
	router.Get("/raw", func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(http.StatusNoContent) })
	return router, api
}

type StatusOutput struct {
	CacheControl string `header:"Cache-Control"`
	Body         struct {
		Open     bool    `json:"open"`
		Degrees  float32 `json:"degrees" doc:"Water temperature"`
		Greeting string  `json:"greeting,omitempty" example:"hello"`
	}
}

func status(context.Context, *struct{}) (*StatusOutput, error) {
	out := &StatusOutput{CacheControl: "no-store"}
	out.Body.Open = true
	return out, nil
}

type tankInput struct {
	TankID int `path:"tank-id" minimum:"1"`
}

type feedInput struct {
	tankInput
	DryRun bool `query:"dryRun"`
	Body   struct {
		Grams float64 `json:"grams" exclusiveMinimum:"0"`
		Kind  string  `json:"kind" enum:"flakes,shrimp"`
	}
}

func feed(context.Context, *feedInput) (*struct{}, error) { return nil, nil }

func nothing(context.Context, *struct{}) (*struct{}, error) { return nil, nil }

// Tickets registers itself through AutoRegister.
type Tickets struct{}

func (t *Tickets) RegisterSell(api huma.API) {
	huma.Put(api, "/tickets/{number}", func(_ context.Context, in *struct {
		Number string `path:"number"`
		Body   struct {
			Seats int `json:"seats" minimum:"1"`
		}
	}) (*struct{ Status int }, error) {
		return &struct{ Status int }{Status: http.StatusCreated}, nil
	})
}

func login(api huma.API) func(huma.Context, func(huma.Context)) {
	return func(ctx huma.Context, next func(huma.Context)) {
		if len(ctx.Operation().Security) > 0 && ctx.Header("Authorization") != "Bearer letmein" {
			_ = huma.WriteErr(api, ctx, http.StatusUnauthorized, "login needed")
			return
		}
		next(ctx)
	}
}
