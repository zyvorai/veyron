// Package specgate checks JSON values against the OpenAPI document the Veyron
// server emits (integrations/spec/veyron-openapi.json, generated from the Rust
// handler types). The provider's fake API and its client are held to it, so a
// shape the real handlers do not produce fails a test instead of hiding in a
// hand-written fake.
package specgate

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strings"
)

// Spec is the parsed OpenAPI document.
type Spec struct {
	doc map[string]any
}

// Load finds integrations/spec/veyron-openapi.json above the working directory.
func Load() (*Spec, error) {
	dir, err := os.Getwd()
	if err != nil {
		return nil, err
	}
	for {
		p := filepath.Join(dir, "integrations", "spec", "veyron-openapi.json")
		if b, err := os.ReadFile(p); err == nil {
			var doc map[string]any
			if err := json.Unmarshal(b, &doc); err != nil {
				return nil, err
			}
			return &Spec{doc: doc}, nil
		}
		parent := filepath.Dir(dir)
		if parent == dir {
			return nil, fmt.Errorf("integrations/spec/veyron-openapi.json not found above the working directory")
		}
		dir = parent
	}
}

func asMap(v any) map[string]any { m, _ := v.(map[string]any); return m }

// operation finds the operation for a concrete request path ("/api/v1/vms/ns/web").
func (s *Spec) operation(method, path string) map[string]any {
	paths := asMap(s.doc["paths"])
	keys := make([]string, 0, len(paths))
	for k := range paths {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	for _, tmpl := range keys {
		re := "^" + regexp.MustCompile(`\\\{[^}]+\\\}`).ReplaceAllString(regexp.QuoteMeta(tmpl), `[^/]+`) + "$"
		if regexp.MustCompile(re).MatchString(path) {
			if op := asMap(asMap(paths[tmpl])[strings.ToLower(method)]); op != nil {
				return op
			}
		}
	}
	return nil
}

func jsonSchema(content any) map[string]any {
	return asMap(asMap(asMap(content)["application/json"])["schema"])
}

// ResponseSchema returns the schema of the `data` a route answers with at status.
func (s *Spec) ResponseSchema(method, path string, status int) (map[string]any, bool) {
	op := s.operation(method, path)
	if op == nil {
		return nil, false
	}
	r := asMap(asMap(op["responses"])[fmt.Sprint(status)])
	if r == nil {
		return nil, false
	}
	return jsonSchema(r["content"]), true
}

// RequestSchema returns the request-body schema of a route.
func (s *Spec) RequestSchema(method, path string) (map[string]any, bool) {
	op := s.operation(method, path)
	if op == nil {
		return nil, false
	}
	b := asMap(op["requestBody"])
	if b == nil {
		return nil, false
	}
	return jsonSchema(b["content"]), true
}

// Enveloped reports whether the route wraps its answer in {status, success, data, ...}.
func (s *Spec) Enveloped(method, path string) bool {
	op := s.operation(method, path)
	if op == nil {
		return true
	}
	v, ok := op["x-veyron-envelope"].(bool)
	return !ok || v
}

func (s *Spec) resolve(schema map[string]any) map[string]any {
	for {
		if ref, ok := schema["$ref"].(string); ok {
			schema = asMap(asMap(asMap(s.doc["components"])["schemas"])[strings.TrimPrefix(ref, "#/components/schemas/")])
			continue
		}
		if all, ok := schema["allOf"].([]any); ok && len(all) == 1 {
			schema = asMap(all[0])
			continue
		}
		return schema
	}
}

// Check returns every way value departs from schema: missing required keys, keys
// the schema does not list, and scalar type mismatches.
func (s *Spec) Check(schema map[string]any, value any) []string {
	var out []string
	s.check(schema, value, "$", &out)
	return out
}

func (s *Spec) check(schema map[string]any, value any, at string, out *[]string) {
	schema = s.resolve(schema)
	if schema == nil {
		*out = append(*out, at+": schema not found")
		return
	}
	if value == nil {
		if n, _ := schema["nullable"].(bool); !n {
			*out = append(*out, at+": null but the schema is not nullable")
		}
		return
	}
	switch schema["type"] {
	case "string":
		if _, ok := value.(string); !ok {
			*out = append(*out, fmt.Sprintf("%s: %v is not a string", at, value))
		}
	case "boolean":
		if _, ok := value.(bool); !ok {
			*out = append(*out, fmt.Sprintf("%s: %v is not a boolean", at, value))
		}
	case "integer", "number":
		if _, ok := value.(float64); !ok {
			*out = append(*out, fmt.Sprintf("%s: %v is not a number", at, value))
		}
	case "array":
		arr, ok := value.([]any)
		if !ok {
			*out = append(*out, fmt.Sprintf("%s: not an array", at))
			return
		}
		for i, v := range arr {
			s.check(asMap(schema["items"]), v, fmt.Sprintf("%s[%d]", at, i), out)
		}
	case "object":
		obj, ok := value.(map[string]any)
		if !ok {
			*out = append(*out, fmt.Sprintf("%s: not an object", at))
			return
		}
		props := asMap(schema["properties"])
		if props == nil {
			return // free-form object
		}
		if req, ok := schema["required"].([]any); ok {
			for _, r := range req {
				if _, have := obj[r.(string)]; !have {
					*out = append(*out, fmt.Sprintf("%s: missing required `%v`", at, r))
				}
			}
		}
		keys := make([]string, 0, len(obj))
		for k := range obj {
			keys = append(keys, k)
		}
		sort.Strings(keys)
		for _, k := range keys {
			p, ok := props[k]
			if !ok {
				*out = append(*out, fmt.Sprintf("%s: key `%s` is not in the schema", at, k))
				continue
			}
			s.check(asMap(p), obj[k], at+"."+k, out)
		}
	}
}
