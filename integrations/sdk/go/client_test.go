package veyron

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

func ok(data string) string {
	return `{"status":200,"success":true,"data":` + data + `,"metadata":{"request_id":"r-0"}}`
}
func fail(code, msg string) string {
	return `{"status":0,"success":false,"data":null,"error":{"code":"` + code + `","message":"` + msg + `"},"metadata":{"request_id":"r-9"}}`
}

func newClient(t *testing.T, h http.HandlerFunc, opts ...Option) (*Client, *httptest.Server) {
	t.Helper()
	srv := httptest.NewServer(h)
	t.Cleanup(srv.Close)
	c, err := New(srv.URL, append([]Option{WithToken("s3cret-token"), WithRetries(2, time.Millisecond)}, opts...)...)
	if err != nil {
		t.Fatal(err)
	}
	return c, srv
}

func TestListVMsTypedAndBearer(t *testing.T) {
	var auth, rawq string
	c, _ := newClient(t, func(w http.ResponseWriter, r *http.Request) {
		auth, rawq = r.Header.Get("Authorization"), r.URL.RawQuery
		io.WriteString(w, ok(`[{"name":"a","namespace":"nc-1","status":"Running","ready":true}]`))
	})
	vms, err := c.ListVMs(context.Background(), "nc-1")
	if err != nil || len(vms) != 1 || vms[0].Name != "a" || !vms[0].Ready {
		t.Fatalf("got %+v %v", vms, err)
	}
	if auth != "Bearer s3cret-token" || rawq != "namespace=nc-1" {
		t.Fatalf("auth=%q q=%q", auth, rawq)
	}
}

func TestTokenFromEnv(t *testing.T) {
	t.Setenv("VEYRON_TOKEN", "envtok")
	var auth string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		auth = r.Header.Get("Authorization")
		io.WriteString(w, ok(`{"status":"healthy","version":"v1","service":"veyron-api","cluster_context":"c"}`))
	}))
	defer srv.Close()
	t.Setenv("VEYRON_URL", srv.URL)
	c, err := New("")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := c.HealthCheck(context.Background()); err != nil || auth != "Bearer envtok" {
		t.Fatalf("auth=%q err=%v", auth, err)
	}
}

func TestErrorsTypedAndTokenFree(t *testing.T) {
	cases := []struct {
		status int
		want   error
	}{{401, ErrUnauthorized}, {403, ErrForbidden}, {404, ErrNotFound}, {409, ErrConflict}, {400, ErrInvalid}, {422, ErrInvalid}, {501, ErrNotImplemented}, {500, ErrServer}}
	for _, tc := range cases {
		var hits int32
		c, _ := newClient(t, func(w http.ResponseWriter, r *http.Request) {
			atomic.AddInt32(&hits, 1)
			w.WriteHeader(tc.status)
			io.WriteString(w, fail("CODE_X", "boom"))
		})
		_, err := c.DeleteVM(context.Background(), "n", "x")
		var ae *APIError
		if !errors.Is(err, tc.want) || !errors.As(err, &ae) || ae.Code != "CODE_X" || ae.RequestID != "r-9" || ae.Message != "boom" {
			t.Fatalf("status %d: %v", tc.status, err)
		}
		if strings.Contains(err.Error(), "s3cret-token") || strings.Contains(c.String(), "s3cret-token") {
			t.Fatal("token leaked")
		}
		if hits != 1 {
			t.Fatalf("DELETE retried: %d", hits)
		}
	}
}

func TestAuthStyleError(t *testing.T) {
	c, _ := newClient(t, func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(401)
		io.WriteString(w, `{"error":"UNAUTHORIZED","message":"bad token"}`)
	})
	_, err := c.GetVM(context.Background(), "n", "x")
	var ae *APIError
	if !errors.As(err, &ae) || ae.Code != "UNAUTHORIZED" || ae.Message != "bad token" {
		t.Fatalf("%v", err)
	}
}

func TestGetRetriesThenSucceeds(t *testing.T) {
	var hits int32
	c, _ := newClient(t, func(w http.ResponseWriter, r *http.Request) {
		if atomic.AddInt32(&hits, 1) < 3 {
			w.WriteHeader(503)
			io.WriteString(w, fail("UNAVAILABLE", "later"))
			return
		}
		io.WriteString(w, ok(`[]`))
	})
	if _, err := c.ListVMs(context.Background(), ""); err != nil || hits != 3 {
		t.Fatalf("hits=%d err=%v", hits, err)
	}
}

func TestPostNeverRetried(t *testing.T) {
	var hits int32
	c, _ := newClient(t, func(w http.ResponseWriter, r *http.Request) {
		atomic.AddInt32(&hits, 1)
		w.WriteHeader(503)
		io.WriteString(w, fail("UNAVAILABLE", "later"))
	})
	if _, err := c.StartVM(context.Background(), "n", "x"); !errors.Is(err, ErrServer) || hits != 1 {
		t.Fatalf("hits=%d err=%v", hits, err)
	}
}

func TestTransportErrorAndTimeout(t *testing.T) {
	c, err := New("http://127.0.0.1:1", WithRetries(1, time.Millisecond), WithTimeout(time.Second))
	if err != nil {
		t.Fatal(err)
	}
	var te *TransportError
	if _, err := c.ListVMs(context.Background(), ""); !errors.As(err, &te) {
		t.Fatalf("want TransportError, got %v", err)
	}
	slow, _ := newClient(t, func(w http.ResponseWriter, r *http.Request) { time.Sleep(300 * time.Millisecond) }, WithTimeout(50*time.Millisecond), WithRetries(0, 0))
	if _, err := slow.ListVMs(context.Background(), ""); !errors.As(err, &te) {
		t.Fatalf("want timeout TransportError, got %v", err)
	}
}

func TestCreateVMBodyOmitsUnsetAndKeepsFalse(t *testing.T) {
	var got map[string]any
	c, _ := newClient(t, func(w http.ResponseWriter, r *http.Request) {
		json.NewDecoder(r.Body).Decode(&got)
		io.WriteString(w, ok(`{"message":"created"}`))
	})
	f, cpus := false, 2
	m, err := c.CreateVM(context.Background(), &CreateVmRequest{Name: "web", CPUs: &cpus, Start: &f})
	if err != nil || m.Message != "created" {
		t.Fatal(err, m)
	}
	if len(got) != 3 || got["name"] != "web" || got["start"] != false || got["cpus"] != float64(2) {
		t.Fatalf("body %v", got)
	}
}

func TestPathEscapeAndEmptyPostBody(t *testing.T) {
	var path, body string
	c, _ := newClient(t, func(w http.ResponseWriter, r *http.Request) {
		path = r.URL.EscapedPath()
		b, _ := io.ReadAll(r.Body)
		body = string(b)
		io.WriteString(w, ok(`{"message":"restoring"}`))
	})
	if _, err := c.RestoreSnapshot(context.Background(), "n/x", "a b", nil); err != nil {
		t.Fatal(err)
	}
	if path != "/api/v1/snapshots/n%2Fx/a%20b/restore" || body != "{}" {
		t.Fatalf("path=%q body=%q", path, body)
	}
}

func TestSnapshotsList(t *testing.T) {
	c, _ := newClient(t, func(w http.ResponseWriter, r *http.Request) {
		io.WriteString(w, ok(`[{"name":"s1","vm_name":"vm1","ready":true,"type":"Disk (CSI)"}]`))
	})
	s, err := c.ListVMSnapshots(context.Background(), "n", "vm1")
	if err != nil || s[0].Type != "Disk (CSI)" || s[0].VMName != "vm1" {
		t.Fatal(err, s)
	}
}

func TestBadBaseURLAndCABundle(t *testing.T) {
	if _, err := New("ftp://x"); err == nil {
		t.Fatal("want error")
	}
	if _, err := New("http://x", WithCABundle("/nonexistent.pem")); err == nil {
		t.Fatal("want error")
	}
}
