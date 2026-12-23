package main

// Asks go-restful for its own routes and writes them to $TRUTH_OUT.
// Every listed route is then called once without and once with a login.

import (
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"regexp"
	"runtime"
	"runtime/debug"
	"sort"
	"strings"
	"testing"

	restfulspec "github.com/emicklei/go-restful-openapi/v2"

	"example.test/vinylstore/store"
)

type param struct {
	Name     string `json:"name"`
	In       string `json:"in"`
	Required bool   `json:"required"`
	Pattern  string `json:"pattern,omitempty"`
	Wildcard bool   `json:"wildcard,omitempty"`
	Unnamed  bool   `json:"unnamed,omitempty"`
}

type login struct {
	Required  bool   `json:"required"`
	Challenge string `json:"challenge,omitempty"`
}

type operation struct {
	Method          string  `json:"method"`
	Path            string  `json:"path"`
	Raw             string  `json:"raw_path"`
	Host            string  `json:"host,omitempty"`
	Kind            string  `json:"kind,omitempty"`
	Parameters      []param `json:"parameters"`
	Auth            *login  `json:"auth,omitempty"`
	StatusNoLogin   int     `json:"status_without_login,omitempty"`
	StatusWithLogin int     `json:"status_with_login,omitempty"`
	ContentType     string  `json:"content_type,omitempty"`
}

type truth struct {
	Framework   string      `json:"framework"`
	Version     string      `json:"version"`
	HowObtained string      `json:"how_obtained"`
	Verified    bool        `json:"verified_by_running"`
	Notes       string      `json:"notes,omitempty"`
	Operations  []operation `json:"operations"`
	RuntimeOnly []operation `json:"runtime_only"`
	Implicit    []operation `json:"implicit"`
}

const samplePath = "7"

func forms(ops []operation) []operation { return ops }

var placeholder = regexp.MustCompile(`\{(\w+)(\.\.\.)?(?::((?:[^{}]|\{[^{}]*\})*))?\}|\*\w*$`)

// openAPI rewrites the framework's own path form to {name}.
func openAPI(raw string) (string, []param) {
	params := []param{}
	path := placeholder.ReplaceAllStringFunc(raw, func(m string) string {
		p := param{In: "path", Required: true}
		g := placeholder.FindStringSubmatch(m)
		switch {
		case m[0] == '*' || m[0] == '+':
			p.Wildcard, p.Name = true, m[1:]
			if p.Name == "" {
				p.Name, p.Unnamed = "path", true
			}
		default:
			p.Name = g[1]
			p.Wildcard, p.Pattern = g[2] != "", g[3]
		}
		params = append(params, p)
		return "{" + p.Name + "}"
	})
	return path, params
}

func moduleVersion(path string) string {
	info, _ := debug.ReadBuildInfo()
	for _, d := range info.Deps {
		if d.Path == path {
			return d.Version
		}
	}
	return runtime.Version()
}

func call(method, path, host string, withLogin bool) (int, string, string) {
	if method == "ANY" {
		method = "GET"
	}
	target := regexp.MustCompile(`\{[^{}]+\}`).ReplaceAllString(path, samplePath)
	var body io.Reader
	if method == "POST" || method == "PUT" || method == "PATCH" {
		body = strings.NewReader("{}")
	}
	req := httptest.NewRequest(method, target, body)
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	if host != "" {
		req.Host = host
	}
	if withLogin {
		req.Header.Set("Authorization", "Bearer letmein")
		req.Header.Set("X-Api-Key", "letmein")
	}
	res := serve(req)
	return res.StatusCode, res.Header.Get("WWW-Authenticate"), res.Header.Get("Content-Type")
}

// collapse turns a route that is listed once per method into one ANY operation.
func collapse(ops []operation) []operation {
	usual := []string{"GET", "POST", "PUT", "DELETE", "PATCH", "OPTIONS"}
	have := map[string]bool{}
	for _, o := range ops {
		have[o.Host+o.Path+" "+o.Method] = true
	}
	out := []operation{}
	for _, o := range ops {
		all := true
		for _, m := range usual {
			all = all && have[o.Host+o.Path+" "+m]
		}
		if all && o.Method != "GET" {
			continue
		}
		if all {
			o.Method = "ANY" // HEAD belongs to GET
		}
		out = append(out, o)
	}
	return out
}

func TestTruth(t *testing.T) {
	out := os.Getenv("TRUTH_OUT")
	if out == "" {
		t.Skip("TRUTH_OUT is not set")
	}
	result := truth{Framework: "go-restful", Version: moduleVersion("github.com/emicklei/go-restful/v3"), Verified: true,
		HowObtained: "WebService.Routes() of the running container plus the document that go-restful-openapi builds from the same routes; every route called without and with a login", Notes: "",
		Operations: []operation{}, RuntimeOnly: []operation{}, Implicit: []operation{}}
	for _, o := range forms(list()) {
		if o.Path == "" {
			o.Path, o.Parameters = openAPI(o.Raw)
		}
		status, challenge, _ := call(o.Method, o.Path, o.Host, false)
		o.StatusNoLogin = status
		o.StatusWithLogin, _, o.ContentType = call(o.Method, o.Path, o.Host, true)
		o.Auth = &login{Required: status == http.StatusUnauthorized, Challenge: challenge}
		switch {
		case o.Kind == "implicit":
			result.Implicit = append(result.Implicit, o)
		case strings.HasPrefix(o.Raw, "/from-env"):
			result.RuntimeOnly = append(result.RuntimeOnly, o)
		default:
			result.Operations = append(result.Operations, o)
		}
	}
	result.Operations = collapse(result.Operations)
	for _, ops := range [][]operation{result.Operations, result.Implicit} {
		sort.SliceStable(ops, func(i, j int) bool {
			return ops[i].Path+" "+ops[i].Method < ops[j].Path+" "+ops[j].Method
		})
	}
	text, _ := json.MarshalIndent(result, "", "  ")
	if err := os.WriteFile(out, append(text, '\n'), 0o644); err != nil {
		t.Fatal(err)
	}
	observe(t, out)
}

// observe serves the application on a loopback port and lets tools/observe.py call it with the
// full requests of truth_calls.json; the answers become "observed" in truth.json.
func observe(t *testing.T, out string) {
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		res := serve(r)
		defer res.Body.Close()
		for name, values := range res.Header {
			w.Header()[name] = values
		}
		w.WriteHeader(res.StatusCode)
		_, _ = io.Copy(w, res.Body)
	}))
	defer server.Close()
	text, err := exec.Command("python3", os.Getenv("OBSERVE"), out, "truth_calls.json", server.URL).CombinedOutput()
	if err != nil {
		t.Fatal(string(text))
	}
}

var app = store.Container()

// list also writes the OpenAPI document to openapi.json for openapi_to_truth.py.
func list() []operation {
	text, err := json.Marshal(restfulspec.BuildSwagger(store.Spec(app)))
	if err != nil {
		panic(err)
	}
	if err := os.WriteFile("openapi.json", text, 0o644); err != nil {
		panic(err)
	}
	var ops []operation
	for _, ws := range app.RegisteredWebServices() {
		for _, r := range ws.Routes() {
			o := operation{Method: r.Method, Raw: r.Path}
			// "/records" and "/records/" are the same route; the OpenAPI document writes the short form.
			short := r.Path
			if len(short) > 1 {
				short = strings.TrimSuffix(short, "/")
			}
			o.Path, o.Parameters = openAPI(typed.ReplaceAllString(short, "{$1}"))
			if strings.HasSuffix(r.Path, ":*}") {
				o.Parameters[len(o.Parameters)-1].Wildcard = true
			}
			if strings.HasPrefix(r.Path, "/apidocs") {
				o.Kind = "implicit"
			}
			ops = append(ops, o)
		}
	}
	return ops
}

var typed = regexp.MustCompile(`\{([\w-]+):[^{}]*\}`)

func serve(req *http.Request) *http.Response {
	rec := httptest.NewRecorder()
	app.ServeHTTP(rec, req)
	return rec.Result()
}
