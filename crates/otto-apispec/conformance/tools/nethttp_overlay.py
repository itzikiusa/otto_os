#!/usr/bin/env python3
"""Writes overlay.json for "go test -overlay": a net/http whose ServeMux remembers the patterns
it registers and the requests it receives. Matching is not changed."""
import json
import pathlib
import subprocess

root = subprocess.check_output(["go", "env", "GOROOT"], text=True).strip()
source = pathlib.Path(root, "src/net/http/server.go")
text = source.read_text()


def put(after, more):
    global text
    assert text.count(after) == 1, after
    text = text.replace(after, after + more)


put("func (mux *ServeMux) registerErr(patstr string, handler Handler) error {\n", "\tif patstr != \"\" {\n\t\tTruthPatterns[mux] = append(TruthPatterns[mux], patstr)\n\t}\n")
put("func (mux *ServeMux) ServeHTTP(w ResponseWriter, r *Request) {\n", "\tTruthHits = append(TruthHits, TruthHit{mux, r.URL.Path})\n")
text += """
type TruthHit struct {
	Mux  *ServeMux
	Path string
}

var (
	TruthPatterns = map[*ServeMux][]string{}
	TruthHits     []TruthHit
)
"""
copy = pathlib.Path("overlay_server.go.txt").absolute()
copy.write_text(text)
pathlib.Path("overlay.json").write_text(json.dumps({"Replace": {str(source): str(copy)}}))
