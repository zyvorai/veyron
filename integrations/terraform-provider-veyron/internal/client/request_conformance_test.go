package client_test

import (
	"context"
	"encoding/json"
	"strings"
	"testing"

	"github.com/zyvorai/veyron/integrations/terraform-provider-veyron/internal/client"
	"github.com/zyvorai/veyron/integrations/terraform-provider-veyron/internal/fakeapi"
	"github.com/zyvorai/veyron/integrations/terraform-provider-veyron/internal/specgate"
)

// TestClientRequestBodiesMatchTheServerSpec sends every write the provider makes and holds the
// JSON body to the request schema derived from the real handler's input type.
func TestClientRequestBodiesMatchTheServerSpec(t *testing.T) {
	spec, err := specgate.Load()
	if err != nil {
		t.Fatal(err)
	}
	f := fakeapi.New("tok")
	defer f.Close()
	f.Seed("ns", "web")
	c, err := client.New(client.Config{URL: f.Server.URL, Token: "tok"})
	if err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	cpus := int64(2)
	start := false
	if _, err := c.CreateVM(ctx, client.CreateVMRequest{Name: "db", Namespace: "ns", Template: "ubuntu", Profile: "small",
		InstanceType: "u1.large", CPUs: &cpus, Memory: "4Gi", DiskSize: "20Gi", CloudInit: "#cloud-config", Start: &start}); err != nil {
		t.Fatal(err)
	}
	if err := c.UpdateVM(ctx, "ns", "web", &cpus, "8Gi"); err != nil {
		t.Fatal(err)
	}
	if err := c.CreateNAD(ctx, "ns", "lab", "{}", "10.1.0.0/24"); err != nil {
		t.Fatal(err)
	}
	checked := 0
	for _, r := range f.Requests() {
		if r.Body == "" {
			continue
		}
		schema, ok := spec.RequestSchema(r.Method, r.Path)
		if !ok {
			t.Errorf("%s %s has a body but the server spec lists none", r.Method, r.Path)
			continue
		}
		var body any
		if err := json.Unmarshal([]byte(r.Body), &body); err != nil {
			t.Fatal(err)
		}
		for _, p := range spec.Check(schema, body) {
			t.Errorf("%s %s: %s", r.Method, strings.TrimPrefix(r.Path, "/api/v1"), p)
		}
		checked++
	}
	if checked != 3 {
		t.Fatalf("expected 3 request bodies, checked %d", checked)
	}
}
