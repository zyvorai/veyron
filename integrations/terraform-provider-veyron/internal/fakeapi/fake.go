// Package fakeapi is an in-memory httptest fake of the slice of the Veyron REST
// API the provider uses. It mirrors the response shapes read from the Rust
// handlers; it is NOT Veyron, and passing against it proves nothing about a live
// cluster.
package fakeapi

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"sort"
	"strings"
	"sync"
)

// VM is the fake's stored machine.
type VM struct {
	Name, Namespace, Status, CPU, Memory, Disk, IP, Node, Message string
	Ready                                                         bool
	// ReadsUntilRunning counts GETs still to serve as "Pending" after create.
	ReadsUntilRunning int
	// ReadsUntilGone counts GETs still to serve after DELETE (finalizers).
	ReadsUntilGone int
	Deleting       bool
}

// Request is one recorded call.
type Request struct {
	Method, Path, RawQuery string
	Body                   string
	Auth                   string
}

// Fake is the fake server state.
type Fake struct {
	Server *httptest.Server
	Token  string

	mu   sync.Mutex
	VMs  map[string]*VM // key ns/name
	NADs map[string]map[string]string
	Log  []Request

	// PendingReads is how many list/get calls show a new machine as Pending.
	PendingReads int
	// DeleteReads is how many calls still show a deleted machine.
	DeleteReads int
	// FailCreateStatus, when set, makes created machines go to this status forever.
	FailCreateStatus string
	// NeverReady keeps created machines Pending forever.
	NeverReady bool
	Nodes      []map[string]any
}

// New starts a plain-HTTP fake requiring the bearer token.
func New(token string) *Fake {
	f := newFake(token)
	f.Server = httptest.NewServer(f)
	return f
}

// NewTLS starts a TLS fake with an httptest certificate.
func NewTLS(token string) *Fake {
	f := newFake(token)
	f.Server = httptest.NewTLSServer(f)
	return f
}

func newFake(token string) *Fake {
	return &Fake{
		Token: token, VMs: map[string]*VM{}, NADs: map[string]map[string]string{},
		PendingReads: 2, DeleteReads: 1,
		Nodes: []map[string]any{{
			"name": "nc-node-1", "status": "Ready", "roles": []string{"control-plane"},
			"cpu_capacity": "8", "memory_capacity": "32Gi", "cpu_allocatable": "7800m", "memory_allocatable": "31Gi",
			"kubelet_version": "v1.31.0", "os_image": "Fake OS", "kernel_version": "6.1.0",
			"age": "3d", "unschedulable": false, "vm_count": 1,
		}},
	}
}

// Close stops the server.
func (f *Fake) Close() { f.Server.Close() }

// Requests returns a copy of the call log.
func (f *Fake) Requests() []Request {
	f.mu.Lock()
	defer f.mu.Unlock()
	return append([]Request(nil), f.Log...)
}

// Count returns how many logged requests match method and path prefix.
func (f *Fake) Count(method, pathPrefix string) int {
	n := 0
	for _, r := range f.Requests() {
		if r.Method == method && strings.HasPrefix(r.Path, pathPrefix) {
			n++
		}
	}
	return n
}

// Seed adds a running machine.
func (f *Fake) Seed(ns, name string) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.VMs[ns+"/"+name] = &VM{Name: name, Namespace: ns, Status: "Running", Ready: true, CPU: "2", Memory: "4Gi", Disk: "20Gi", IP: "10.0.0.5", Node: "nc-node-1"}
}

// SeedNAD adds a network attachment.
func (f *Fake) SeedNAD(ns, name, config string) {
	f.mu.Lock()
	defer f.mu.Unlock()
	if f.NADs[ns] == nil {
		f.NADs[ns] = map[string]string{}
	}
	f.NADs[ns][name] = config
}

// SetStatus changes a machine behind Terraform's back (drift).
func (f *Fake) SetStatus(ns, name, status string, ready bool) {
	f.mu.Lock()
	defer f.mu.Unlock()
	if v := f.VMs[ns+"/"+name]; v != nil {
		v.Status, v.Ready = status, ready
	}
}

// Remove deletes a machine behind Terraform's back.
func (f *Fake) Remove(ns, name string) {
	f.mu.Lock()
	defer f.mu.Unlock()
	delete(f.VMs, ns+"/"+name)
}

func envelope(w http.ResponseWriter, status int, data any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(map[string]any{
		"status": status, "success": true, "data": data, "error": nil,
		"metadata": map[string]any{"request_id": "fake", "timestamp": "2026-01-01T00:00:00Z"},
	})
}

func envErr(w http.ResponseWriter, status int, code, msg string) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(map[string]any{
		"status": status, "success": false, "data": nil,
		"error":    map[string]any{"code": code, "message": msg},
		"metadata": map[string]any{"request_id": "fake", "timestamp": "2026-01-01T00:00:00Z"},
	})
}

func bare(w http.ResponseWriter, status int, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(v)
}

// ServeHTTP implements http.Handler.
func (f *Fake) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	var body []byte
	if r.Body != nil {
		buf := make([]byte, 1<<20)
		n, _ := r.Body.Read(buf)
		body = buf[:n]
	}
	f.mu.Lock()
	defer f.mu.Unlock()
	f.Log = append(f.Log, Request{r.Method, r.URL.Path, r.URL.RawQuery, string(body), r.Header.Get("Authorization")})

	if r.Header.Get("Authorization") != "Bearer "+f.Token {
		envErr(w, 401, "UNAUTHORIZED", "invalid or missing credentials")
		return
	}
	p := strings.TrimPrefix(r.URL.Path, "/api/v1")
	parts := strings.Split(strings.Trim(p, "/"), "/")
	switch {
	case p == "/vms" && r.Method == http.MethodGet:
		f.listVMs(w, r)
	case p == "/vms" && r.Method == http.MethodPost:
		f.createVM(w, body)
	case len(parts) == 3 && parts[0] == "vms" && r.Method == http.MethodPut:
		f.updateVM(w, parts[1], parts[2], body)
	case len(parts) == 3 && parts[0] == "vms" && r.Method == http.MethodDelete:
		v := f.VMs[parts[1]+"/"+parts[2]]
		if v == nil {
			envErr(w, 404, "NOT_FOUND", "VM not found")
			return
		}
		v.Deleting, v.ReadsUntilGone = true, f.DeleteReads
		envelope(w, 200, map[string]any{"message": "VM '" + parts[2] + "' deleted"})
	case len(parts) == 4 && parts[0] == "vms" && r.Method == http.MethodPost && (parts[3] == "start" || parts[3] == "stop"):
		v := f.VMs[parts[1]+"/"+parts[2]]
		if v == nil {
			envErr(w, 404, "NOT_FOUND", "VM not found")
			return
		}
		if parts[3] == "start" {
			v.Status, v.Ready, v.ReadsUntilRunning = "Pending", false, f.PendingReads
		} else {
			v.Status, v.Ready = "Stopped", false
		}
		envelope(w, 200, map[string]any{"message": "ok"})
	case p == "/nodes" && r.Method == http.MethodGet:
		envelope(w, 200, f.Nodes)
	case p == "/network/nads" && r.Method == http.MethodGet:
		f.listNADs(w, r)
	case p == "/network/nads" && r.Method == http.MethodPost:
		var req struct{ Name, Namespace, Config, Cidr string }
		_ = json.Unmarshal(body, &req)
		if req.Name == "" {
			bare(w, 400, map[string]any{"error": "name required"})
			return
		}
		if req.Namespace == "" {
			req.Namespace = "default"
		}
		if f.NADs[req.Namespace] == nil {
			f.NADs[req.Namespace] = map[string]string{}
		}
		if _, dup := f.NADs[req.Namespace][req.Name]; dup {
			bare(w, 500, map[string]any{"error": "already exists"})
			return
		}
		cfg := req.Config
		if cfg == "" {
			cidr := req.Cidr
			if cidr == "" {
				cidr = "10.244.100.0/24"
			}
			cfg = `{"cniVersion":"0.3.1","type":"bridge","bridge":"br-` + req.Name + `","ipam":{"type":"host-local","subnet":"` + cidr + `"}}`
		}
		f.NADs[req.Namespace][req.Name] = cfg
		bare(w, 201, map[string]any{"status": "created", "name": req.Name, "namespace": req.Namespace})
	case len(parts) == 4 && parts[0] == "network" && parts[1] == "nads" && r.Method == http.MethodDelete:
		if _, ok := f.NADs[parts[2]][parts[3]]; !ok {
			bare(w, 404, map[string]any{"error": "not found"})
			return
		}
		delete(f.NADs[parts[2]], parts[3])
		bare(w, 200, map[string]any{"status": "deleted", "name": parts[3], "namespace": parts[2]})
	default:
		envErr(w, 404, "NOT_FOUND", "no such route in the fake")
	}
}

func (f *Fake) listVMs(w http.ResponseWriter, r *http.Request) {
	ns := r.URL.Query().Get("namespace")
	keys := make([]string, 0, len(f.VMs))
	for k := range f.VMs {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	out := []map[string]any{}
	for _, k := range keys {
		v := f.VMs[k]
		if ns != "" && v.Namespace != ns {
			continue
		}
		// Each listing advances async state, like time passing.
		if v.Deleting {
			if v.ReadsUntilGone <= 0 {
				delete(f.VMs, k)
				continue
			}
			v.ReadsUntilGone--
			v.Status, v.Ready = "Terminating", false
		} else if v.Status == "Pending" && !f.NeverReady && f.FailCreateStatus == "" {
			if v.ReadsUntilRunning <= 0 {
				v.Status, v.Ready, v.IP, v.Node = "Running", true, "10.0.0.9", "nc-node-1"
			} else {
				v.ReadsUntilRunning--
			}
		}
		out = append(out, map[string]any{
			"name": v.Name, "namespace": v.Namespace, "status": v.Status, "cpu": v.CPU, "memory": v.Memory,
			"age": "1m", "ready": v.Ready, "disk": v.Disk, "ip": v.IP, "node": v.Node, "message": v.Message,
		})
	}
	envelope(w, 200, out)
}

func (f *Fake) createVM(w http.ResponseWriter, body []byte) {
	var req struct {
		Name      string `json:"name"`
		Namespace string `json:"namespace"`
		Template  string `json:"template"`
		CPUs      *int64 `json:"cpus"`
		Memory    string `json:"memory"`
		DiskSize  string `json:"disk_size"`
		Start     *bool  `json:"start"`
	}
	_ = json.Unmarshal(body, &req)
	if req.Namespace == "" {
		req.Namespace = "default"
	}
	key := req.Namespace + "/" + req.Name
	if _, ok := f.VMs[key]; ok {
		envErr(w, 409, "VM_EXISTS", "VM '"+req.Name+"' already exists")
		return
	}
	v := &VM{Name: req.Name, Namespace: req.Namespace, CPU: "1", Memory: "2Gi", Disk: "10Gi", Status: "Pending", ReadsUntilRunning: f.PendingReads}
	if req.CPUs != nil {
		v.CPU = itoa(*req.CPUs)
	}
	if req.Memory != "" {
		v.Memory = req.Memory
	}
	if req.DiskSize != "" {
		v.Disk = req.DiskSize
	}
	started := req.Start == nil || *req.Start
	if !started {
		v.Status = "Stopped"
	}
	if f.FailCreateStatus != "" {
		v.Status, v.Message = f.FailCreateStatus, "scheduling failed (fake)"
	}
	f.VMs[key] = v
	// Same keys as the server's CreateVmResult: `internet` is always present, the SSH forward is
	// null unless Veyron picked a host port.
	envelope(w, 200, map[string]any{
		"message": "created", "name": req.Name, "namespace": req.Namespace, "started": started,
		"internet": map[string]any{"applied": false, "skipped": true}, "ssh_port": nil, "ssh_user": nil,
	})
}

func (f *Fake) updateVM(w http.ResponseWriter, ns, name string, body []byte) {
	v := f.VMs[ns+"/"+name]
	if v == nil {
		envErr(w, 404, "NOT_FOUND", "VM not found")
		return
	}
	var req struct {
		CPUs   *int64 `json:"cpus"`
		Memory string `json:"memory"`
	}
	_ = json.Unmarshal(body, &req)
	if req.CPUs != nil {
		v.CPU = itoa(*req.CPUs)
	}
	if req.Memory != "" {
		v.Memory = req.Memory
	}
	envelope(w, 200, map[string]any{"message": "VM '" + name + "' updated"})
}

func (f *Fake) listNADs(w http.ResponseWriter, r *http.Request) {
	scope := r.URL.Query().Get("namespace")
	out := []map[string]any{}
	for ns, m := range f.NADs {
		if scope != "" && scope != "all" && scope != ns {
			continue
		}
		for name, cfg := range m {
			out = append(out, map[string]any{"name": name, "namespace": ns, "config": cfg, "scope": "namespace"})
		}
	}
	bare(w, 200, out)
}

func itoa(n int64) string {
	b, _ := json.Marshal(n)
	return string(b)
}
