package fakeapi_test

import (
	"bytes"
	"encoding/json"
	"io"
	"net/http"
	"strings"
	"testing"

	"github.com/zyvorai/veyron/integrations/terraform-provider-veyron/internal/fakeapi"
	"github.com/zyvorai/veyron/integrations/terraform-provider-veyron/internal/specgate"
)

func call(t *testing.T, f *fakeapi.Fake, method, path, body string) (int, any) {
	t.Helper()
	req, _ := http.NewRequest(method, f.Server.URL+path, bytes.NewBufferString(body))
	req.Header.Set("Authorization", "Bearer "+f.Token)
	if body != "" {
		req.Header.Set("Content-Type", "application/json")
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	raw, _ := io.ReadAll(resp.Body)
	var v any
	if err := json.Unmarshal(raw, &v); err != nil {
		t.Fatalf("%s %s: not JSON: %s", method, path, raw)
	}
	return resp.StatusCode, v
}

// TestFakeAnswersMatchTheServerSpec holds every success answer of the fake to the schema the
// real server's handler types produce (integrations/spec/veyron-openapi.json). A field the real
// server always sends but the fake leaves out, or one the real server never sends, fails here.
func TestFakeAnswersMatchTheServerSpec(t *testing.T) {
	spec, err := specgate.Load()
	if err != nil {
		t.Fatal(err)
	}
	f := fakeapi.New("tok")
	defer f.Close()
	f.Seed("ns", "web")
	f.SeedNAD("ns", "lab", `{"cniVersion":"0.3.1"}`)

	steps := []struct{ method, path, body string }{
		{"GET", "/api/v1/vms?namespace=ns", ""},
		{"POST", "/api/v1/vms", `{"name":"db","namespace":"ns","cpus":2,"memory":"4Gi","start":true}`},
		{"PUT", "/api/v1/vms/ns/web", `{"cpus":4,"memory":"8Gi"}`},
		{"POST", "/api/v1/vms/ns/web/stop", ""},
		{"POST", "/api/v1/vms/ns/web/start", ""},
		{"GET", "/api/v1/nodes", ""},
		{"GET", "/api/v1/network/nads", ""},
		{"POST", "/api/v1/network/nads", `{"name":"n2","namespace":"ns"}`},
		{"DELETE", "/api/v1/network/nads/ns/n2", ""},
		{"DELETE", "/api/v1/vms/ns/web", ""},
	}
	for _, st := range steps {
		code, v := call(t, f, st.method, st.path, st.body)
		pathOnly := strings.SplitN(st.path, "?", 2)[0]
		schema, ok := spec.ResponseSchema(st.method, pathOnly, code)
		if !ok {
			t.Errorf("%s %s answered %d, which the server spec does not list", st.method, st.path, code)
			continue
		}
		data := v
		if spec.Enveloped(st.method, pathOnly) {
			data = v.(map[string]any)["data"]
		}
		for _, problem := range spec.Check(schema, data) {
			t.Errorf("%s %s: %s", st.method, st.path, problem)
		}
	}
}
