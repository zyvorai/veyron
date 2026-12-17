package client

import (
	"context"
	"crypto/x509"
	"encoding/pem"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/zyvorai/veyron/integrations/terraform-provider-veyron/internal/fakeapi"
)

const tok = "s3cret-token-value"

func newClient(t *testing.T, f *fakeapi.Fake, mod func(*Config)) *Client {
	t.Helper()
	cfg := Config{URL: f.Server.URL, Token: tok}
	if mod != nil {
		mod(&cfg)
	}
	c, err := New(cfg)
	if err != nil {
		t.Fatal(err)
	}
	return c
}

func TestNewValidation(t *testing.T) {
	for name, cfg := range map[string]Config{
		"no url":      {Token: "x"},
		"bad scheme":  {URL: "ftp://x", Token: "x"},
		"no token":    {URL: "http://x"},
		"bad ca file": {URL: "http://x", Token: "x", CABundle: "/nonexistent/ca.pem"},
		"bad ca pem":  {URL: "http://x", Token: "x", CABundle: "-----BEGIN CERTIFICATE-----\nnope\n-----END CERTIFICATE-----"},
	} {
		if _, err := New(cfg); err == nil {
			t.Errorf("%s: expected error", name)
		}
	}
}

func TestBearerAndEnvelope(t *testing.T) {
	f := fakeapi.New(tok)
	defer f.Close()
	f.Seed("default", "web")
	c := newClient(t, f, nil)
	vms, err := c.ListVMs(context.Background(), "default")
	if err != nil || len(vms) != 1 || vms[0].Name != "web" || !vms[0].Ready {
		t.Fatalf("list: %v %+v", err, vms)
	}
	if got := f.Requests()[0].Auth; got != "Bearer "+tok {
		t.Fatalf("auth header = %q", got)
	}
}

func TestErrorsNeverContainToken(t *testing.T) {
	f := fakeapi.New(tok)
	defer f.Close()
	c, _ := New(Config{URL: f.Server.URL, Token: "wrong-" + tok})
	_, err := c.ListVMs(context.Background(), "")
	var ae *APIError
	if !errors.As(err, &ae) || ae.Status != 401 || ae.Code != "UNAUTHORIZED" {
		t.Fatalf("want 401 APIError, got %v", err)
	}
	if strings.Contains(err.Error(), tok) {
		t.Fatal("error leaks token")
	}
	// Connection errors too.
	c2, _ := New(Config{URL: "http://127.0.0.1:1", Token: tok})
	_, err = c2.ListVMs(context.Background(), "")
	if err == nil || strings.Contains(err.Error(), tok) {
		t.Fatalf("connection error should exist and not leak: %v", err)
	}
}

func TestNotFoundAndConflict(t *testing.T) {
	f := fakeapi.New(tok)
	defer f.Close()
	c := newClient(t, f, nil)
	if _, err := c.GetVM(context.Background(), "default", "nope"); !IsNotFound(err) {
		t.Fatalf("want not found: %v", err)
	}
	if _, err := c.CreateVM(context.Background(), CreateVMRequest{Name: "a"}); err != nil {
		t.Fatal(err)
	}
	_, err := c.CreateVM(context.Background(), CreateVMRequest{Name: "a"})
	var ae *APIError
	if !errors.As(err, &ae) || ae.Status != 409 || ae.Code != "VM_EXISTS" {
		t.Fatalf("want 409 VM_EXISTS: %v", err)
	}
}

func TestBareErrorBody(t *testing.T) {
	f := fakeapi.New(tok)
	defer f.Close()
	c := newClient(t, f, nil)
	err := c.CreateNAD(context.Background(), "default", "", "", "")
	var ae *APIError
	if !errors.As(err, &ae) || ae.Message != "name required" {
		t.Fatalf("bare error not parsed: %v", err)
	}
}

func TestTLSVerification(t *testing.T) {
	f := fakeapi.NewTLS(tok)
	defer f.Close()
	// 1. default: the httptest certificate is untrusted, so the call must fail.
	c, _ := New(Config{URL: f.Server.URL, Token: tok})
	if _, err := c.ListVMs(context.Background(), ""); err == nil {
		t.Fatal("insecure must be off by default: expected a TLS error")
	}
	// 2. CA bundle as PEM text.
	cert := f.Server.Certificate()
	pemText := string(pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: cert.Raw}))
	c, err := New(Config{URL: f.Server.URL, Token: tok, CABundle: pemText})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := c.ListVMs(context.Background(), ""); err != nil {
		t.Fatalf("with CA bundle text: %v", err)
	}
	// 3. CA bundle as a file path.
	path := filepath.Join(t.TempDir(), "ca.pem")
	if err := os.WriteFile(path, []byte(pemText), 0o600); err != nil {
		t.Fatal(err)
	}
	c, _ = New(Config{URL: f.Server.URL, Token: tok, CABundle: path})
	if _, err := c.ListVMs(context.Background(), ""); err != nil {
		t.Fatalf("with CA bundle file: %v", err)
	}
	// 4. insecure opt-in.
	c, _ = New(Config{URL: f.Server.URL, Token: tok, Insecure: true})
	if _, err := c.ListVMs(context.Background(), ""); err != nil {
		t.Fatalf("with insecure: %v", err)
	}
	_ = x509.NewCertPool
}

func TestUpdateAndPower(t *testing.T) {
	f := fakeapi.New(tok)
	defer f.Close()
	f.Seed("default", "web")
	c := newClient(t, f, nil)
	cpus := int64(6)
	if err := c.UpdateVM(context.Background(), "default", "web", &cpus, "8Gi"); err != nil {
		t.Fatal(err)
	}
	vm, _ := c.GetVM(context.Background(), "default", "web")
	if vm.CPU != "6" || vm.Memory != "8Gi" {
		t.Fatalf("not updated: %+v", vm)
	}
	if err := c.PowerVM(context.Background(), "default", "web", "reboot"); err == nil {
		t.Fatal("unsupported action must be refused client-side")
	}
	if err := c.PowerVM(context.Background(), "default", "web", "stop"); err != nil {
		t.Fatal(err)
	}
}

func TestNodesAndNADs(t *testing.T) {
	f := fakeapi.New(tok)
	defer f.Close()
	c := newClient(t, f, nil)
	n, err := c.ListNodes(context.Background())
	if err != nil || len(n) != 1 || n[0].Name != "nc-node-1" || n[0].VMCount != 1 {
		t.Fatalf("nodes: %v %+v", err, n)
	}
	if err := c.CreateNAD(context.Background(), "default", "br0", "", "10.1.0.0/24"); err != nil {
		t.Fatal(err)
	}
	l, _ := c.ListNADs(context.Background(), "default")
	if len(l) != 1 || !strings.Contains(l[0].Config, "10.1.0.0/24") {
		t.Fatalf("nad: %+v", l)
	}
	if err := c.DeleteNAD(context.Background(), "default", "br0"); err != nil {
		t.Fatal(err)
	}
	if err := c.DeleteNAD(context.Background(), "default", "br0"); !IsNotFound(err) {
		t.Fatalf("want 404 got %v", err)
	}
}
