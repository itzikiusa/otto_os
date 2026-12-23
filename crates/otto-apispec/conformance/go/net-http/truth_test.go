package main

// Asks net/http for its own routes and writes them to $TRUTH_OUT.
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
	target := regexp.MustCompile(`\{\w+\}`).ReplaceAllString(path, samplePath)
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
	result := truth{Framework: "net/http", Version: moduleVersion(""), Verified: true,
		HowObtained: "patterns that every http.ServeMux of the running program registered (a copy of net/http, used through \"go test -overlay\", remembers them); every route called without and with a login", Notes: "",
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

var app http.Handler = routes()

// list reads the patterns of the outer http.ServeMux and of every mux mounted below it. Where a mux
// is mounted is seen by sending one request below each prefix pattern.
func list() []operation {
	serve(httptest.NewRequest("GET", "/", nil))
	return patterns(http.TruthHits[0].Mux, "")
}

func patterns(mux *http.ServeMux, prefix string) []operation {
	var ops []operation
	for _, p := range http.TruthPatterns[mux] {
		method, rest, found := strings.Cut(p, " ")
		if !found {
			method, rest = "ANY", p
		}
		slash := strings.Index(rest, "/")
		host, raw := rest[:slash], prefix+rest[slash:]
		if strings.HasSuffix(raw, "/") && raw != "/" {
			req := httptest.NewRequest("GET", raw+"zz", nil)
			req.Header.Set("Authorization", "Bearer letmein")
			http.TruthHits = nil
			serve(req)
			if last := http.TruthHits[len(http.TruthHits)-1]; last.Mux != mux {
				ops = append(ops, patterns(last.Mux, strings.TrimSuffix(raw+"zz", last.Path))...)
				continue
			}
		}
		o := operation{Method: method, Raw: raw, Host: host}
		if strings.HasSuffix(raw, "/") && raw != "/" {
			// A pattern with a slash at the end takes everything below it.
			o.Path, o.Parameters = openAPI(raw + "*")
			if raw == "/photos/" {
				o.Kind = "static"
			}
		} else {
			o.Path, o.Parameters = openAPI(strings.TrimSuffix(raw, "{$}"))
		}
		ops = append(ops, o)
	}
	return ops
}

func serve(req *http.Request) *http.Response {
	rec := httptest.NewRecorder()
	app.ServeHTTP(rec, req)
	return rec.Result()
}
