// Package pm is Otto for scripts in Go.
package pm

import (
	"bufio"
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"strconv"
	"strings"
	"sync"
)

// Error is what Otto answered instead of doing it.
type Error string

func (e Error) Error() string { return string(e) }

var (
	lock    sync.Mutex
	asks    *os.File
	answers *bufio.Reader
)

func call(op string, args ...string) (string, bool) {
	texts := append([]string{op}, args...)
	question := strconv.Itoa(len(texts)) + "\x00"
	for _, text := range texts {
		if strings.Contains(text, "\x00") {
			panic(Error("a text for Otto can't have a NUL character in it"))
		}
		question += text + "\x00"
	}
	lock.Lock()
	defer lock.Unlock()
	if asks == nil {
		asks = os.NewFile(8, "otto")
		answers = bufio.NewReader(os.NewFile(9, "otto"))
	}
	if _, err := asks.WriteString(question); err != nil {
		panic(Error("Otto does not answer any more"))
	}
	tag, text := read(), read()
	switch tag {
	case "e":
		panic(Error(text))
	case "f":
		body, err := os.ReadFile(text)
		if err != nil {
			panic(err)
		}
		return string(body), true
	}
	return text, tag == "s"
}

func read() string {
	text, err := answers.ReadString(0)
	if err != nil {
		panic(Error("Otto does not answer any more"))
	}
	return text[:len(text)-1]
}

func ask(op string, args ...string) string {
	text, _ := call(op, args...)
	return text
}

func number(op string) int {
	n, _ := strconv.Atoi(ask(op))
	return n
}

type variables struct{}

// Environment holds the variables of the environment; a missing one is "".
var Environment, Variables, Globals variables

func (variables) Get(key string) string { return ask("var.get", key) }
func (variables) Set(key, value string) { call("var.set", key, value) }
func (variables) Unset(key string)      { call("var.unset", key) }
func (variables) Has(key string) bool {
	_, ok := call("var.has", key)
	return ok
}

type requestHeaders struct{}

func (requestHeaders) Get(name string) string    { return ask("request.header.get", name) }
func (requestHeaders) Upsert(name, value string) { call("request.header.upsert", name, value) }
func (requestHeaders) Add(name, value string)    { call("request.header.add", name, value) }
func (requestHeaders) Remove(name string)        { call("request.header.remove", name) }

type request struct{ Headers requestHeaders }

// Request is the request about to be sent.
var Request request

func (request) Method() string          { return ask("request.method") }
func (request) SetMethod(method string) { call("request.method", method) }
func (request) URL() string             { return ask("request.url") }
func (request) SetURL(url string)       { call("request.url", url) }
func (request) Body() string            { return ask("request.body") }
func (request) SetBody(body string)     { call("request.body", body) }

type responseHeaders struct{}

func (responseHeaders) Get(name string) string { return ask("response.header", name) }
func (responseHeaders) Has(name string) bool {
	_, ok := call("response.header", name)
	return ok
}

type response struct{ Headers responseHeaders }

// Response is the response to the request.
var Response response

func (response) Code() int         { return number("response.code") }
func (response) Status() string    { return ask("response.status") }
func (response) ResponseTime() int { return number("response.time") }
func (response) Text() string      { return ask("response.text") }

// JSON is the value at a path of the body, for example "data.items[0].id": a
// text as it is, anything else as JSON, "" when it is not there.
func (response) JSON(path string) string { return ask("response.json", path) }

// Test runs a check; it fails when check panics (see Check).
func Test(name string, check func()) {
	defer func() {
		if wrong := recover(); wrong != nil {
			call("test", name, fmt.Sprint(wrong))
			return
		}
		call("test", name)
	}()
	check()
}

// Check ends the script, or the Test around it, unless ok.
func Check(ok bool, message string, args ...any) {
	if !ok {
		panic(Error(fmt.Sprintf(message, args...)))
	}
}

// Log writes one line to the log.
func Log(values ...any) { fmt.Println(values...) }

// JWTOptions of JWT.Sign: HS256, no end and the key as text when left out.
type JWTOptions struct {
	Algorithm        string
	ExpiresInMinutes float64
	KeyEncoding      string
}

type jwt struct{}

// JWT signs tokens.
var JWT jwt

// Sign takes the claims as a map, a struct or JSON text.
func (jwt) Sign(claims any, key string, options ...JWTOptions) string {
	text, ok := claims.(string)
	if !ok {
		var out bytes.Buffer
		encoder := json.NewEncoder(&out)
		encoder.SetEscapeHTML(false)
		if err := encoder.Encode(claims); err != nil {
			panic(err)
		}
		text = out.String()
	}
	args := []string{text, key}
	for _, o := range options {
		if o.Algorithm != "" {
			args = append(args, "algorithm="+o.Algorithm)
		}
		if o.ExpiresInMinutes != 0 {
			args = append(args, "expiresInMinutes="+strconv.FormatFloat(o.ExpiresInMinutes, 'f', -1, 64))
		}
		if o.KeyEncoding != "" {
			args = append(args, "keyEncoding="+o.KeyEncoding)
		}
	}
	return ask("jwt", args...)
}

type crypto struct{}

// Crypto makes digests.
var Crypto crypto

// HmacSha256 answers in "hex" (left out) or "base64".
func (crypto) HmacSha256(text, key string, encoding ...string) string {
	return ask("hmac", append([]string{text, key}, encoding...)...)
}
