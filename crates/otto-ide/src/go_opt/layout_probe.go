// Otto IDE struct layout probe (crates/otto-ide/src/go_opt/layout.rs runs it
// with `go run`): prints, as JSON, every struct type declared in
// the packages named on the command line with each field's size and alignment
// (go/types, sizes for the host GOARCH). Uses only the standard library and
// the export data `go list -export` builds, so it needs no download.
package main

import (
	"encoding/json"
	"go/ast"
	"go/importer"
	"go/parser"
	"go/token"
	"go/types"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
)

type pkg struct {
	ImportPath string
	Dir        string
	GoFiles    []string
	CgoFiles   []string
	Export     string
	DepOnly    bool
}

type field struct {
	Name      string `json:"name"`
	Type      string `json:"type"`
	Size      int64  `json:"size"`
	Align     int64  `json:"align"`
	StartLine int    `json:"start_line"`
	EndLine   int    `json:"end_line"`
	Names     int    `json:"names"`
}

type strct struct {
	Package   string  `json:"package"`
	File      string  `json:"file"`
	Name      string  `json:"name"`
	Line      int     `json:"line"`
	OpenLine  int     `json:"open_line"`
	CloseLine int     `json:"close_line"`
	Size      int64   `json:"size"`
	Fields    []field `json:"fields"`
}

func main() {
	args := append([]string{"list", "-e", "-export", "-deps", "-json=ImportPath,Dir,GoFiles,CgoFiles,Export,DepOnly"}, os.Args[1:]...)
	goBin := os.Getenv("OTTO_GO_BIN")
	if goBin == "" {
		goBin = "go"
	}
	cmd := exec.Command(goBin, args...)
	cmd.Stderr = os.Stderr
	out, err := cmd.StdoutPipe()
	if err != nil {
		panic(err)
	}
	if err := cmd.Start(); err != nil {
		panic(err)
	}
	exports := map[string]string{}
	var roots []pkg
	dec := json.NewDecoder(out)
	for {
		var p pkg
		if err := dec.Decode(&p); err == io.EOF {
			break
		} else if err != nil {
			panic(err)
		}
		exports[p.ImportPath] = p.Export
		if !p.DepOnly {
			roots = append(roots, p)
		}
	}
	_ = cmd.Wait()
	fset := token.NewFileSet()
	imp := importer.ForCompiler(fset, "gc", func(path string) (io.ReadCloser, error) {
		return os.Open(exports[path])
	})
	sizes := types.SizesFor("gc", runtime.GOARCH)
	enc := json.NewEncoder(os.Stdout)
	for _, p := range roots {
		var files []*ast.File
		for _, name := range append(p.GoFiles, p.CgoFiles...) {
			if f, err := parser.ParseFile(fset, filepath.Join(p.Dir, name), nil, parser.ParseComments|parser.SkipObjectResolution); err == nil {
				files = append(files, f)
			}
		}
		info := &types.Info{Defs: map[*ast.Ident]types.Object{}}
		conf := types.Config{Importer: imp, Sizes: sizes, FakeImportC: true, Error: func(error) {}}
		_, _ = conf.Check(p.ImportPath, fset, files, info)
		for _, f := range files {
			ast.Inspect(f, func(n ast.Node) bool {
				spec, ok := n.(*ast.TypeSpec)
				if !ok {
					return true
				}
				st, ok := spec.Type.(*ast.StructType)
				obj := info.Defs[spec.Name]
				if !ok || obj == nil || spec.TypeParams != nil {
					return true
				}
				typ, ok := obj.Type().Underlying().(*types.Struct)
				if !ok || typ.NumFields() < 2 {
					return true
				}
				s := strct{Package: p.ImportPath, File: fset.Position(spec.Pos()).Filename, Name: spec.Name.Name,
					Line: fset.Position(spec.Pos()).Line, OpenLine: fset.Position(st.Fields.Opening).Line,
					CloseLine: fset.Position(st.Fields.Closing).Line, Size: sizes.Sizeof(typ)}
				for k := 0; k < typ.NumFields(); k++ {
					if typ.Field(k).Type() == types.Typ[types.Invalid] {
						return true
					}
				}
				i := 0
				for _, af := range st.Fields.List {
					start := af.Pos()
					if af.Doc != nil {
						start = af.Doc.Pos()
					}
					names := len(af.Names)
					if names == 0 {
						names = 1
					}
					for k := 0; k < names; k++ {
						v := typ.Field(i)
						i++
						s.Fields = append(s.Fields, field{Name: v.Name(), Type: types.TypeString(v.Type(), types.RelativeTo(obj.Pkg())),
							Size: sizes.Sizeof(v.Type()), Align: sizes.Alignof(v.Type()),
							StartLine: fset.Position(start).Line, EndLine: fset.Position(af.End()).Line, Names: names})
					}
				}
				_ = enc.Encode(s)
				return true
			})
		}
	}
}
