// Package client is a small, honest client for the parts of the Veyron REST API
// that the Terraform provider uses. Request and response shapes come from the
// Rust handlers (src/api/http_server/web/vm.rs, resources.rs, handlers/multus.rs).
package client

import (
	"bytes"
	"context"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"strings"
	"time"
)

// Config configures a Client.
type Config struct {
	URL      string
	Token    string // sensitive: never logged, never included in errors
	CABundle string // path to a PEM file, or the PEM text itself
	Insecure bool
	Timeout  time.Duration
	// UserAgent is sent on every request.
	UserAgent string
}

// Client talks to one Veyron API.
type Client struct {
	base      *url.URL
	token     string
	http      *http.Client
	userAgent string
}

// APIError is a non-2xx answer from Veyron.
type APIError struct {
	Status  int
	Code    string
	Message string
}

func (e *APIError) Error() string {
	if e.Code != "" {
		return fmt.Sprintf("veyron API %d %s: %s", e.Status, e.Code, e.Message)
	}
	return fmt.Sprintf("veyron API %d: %s", e.Status, e.Message)
}

// IsNotFound reports whether err is a 404 from the API.
func IsNotFound(err error) bool {
	var ae *APIError
	return errors.As(err, &ae) && ae.Status == http.StatusNotFound
}

// New validates cfg and builds a Client.
func New(cfg Config) (*Client, error) {
	if strings.TrimSpace(cfg.URL) == "" {
		return nil, errors.New("Veyron URL is empty (set `url` or VEYRON_URL)")
	}
	u, err := url.Parse(strings.TrimRight(cfg.URL, "/"))
	if err != nil || (u.Scheme != "http" && u.Scheme != "https") || u.Host == "" {
		return nil, fmt.Errorf("Veyron URL %q is not a valid http(s) URL", cfg.URL)
	}
	if cfg.Token == "" {
		return nil, errors.New("Veyron token is empty (set `token` or VEYRON_TOKEN)")
	}
	tlsCfg := &tls.Config{MinVersion: tls.VersionTLS12}
	if cfg.Insecure {
		tlsCfg.InsecureSkipVerify = true // #nosec G402 -- explicit opt-in
	}
	if cfg.CABundle != "" {
		pem := []byte(cfg.CABundle)
		if !strings.Contains(cfg.CABundle, "BEGIN CERTIFICATE") {
			pem, err = os.ReadFile(cfg.CABundle)
			if err != nil {
				return nil, fmt.Errorf("reading CA bundle: %w", err)
			}
		}
		pool, err := x509.SystemCertPool()
		if err != nil || pool == nil {
			pool = x509.NewCertPool()
		}
		if !pool.AppendCertsFromPEM(pem) {
			return nil, errors.New("CA bundle contains no valid PEM certificates")
		}
		tlsCfg.RootCAs = pool
	}
	timeout := cfg.Timeout
	if timeout == 0 {
		timeout = 60 * time.Second
	}
	ua := cfg.UserAgent
	if ua == "" {
		ua = "terraform-provider-veyron"
	}
	return &Client{
		base:      u,
		token:     cfg.Token,
		userAgent: ua,
		http: &http.Client{
			Timeout:   timeout,
			Transport: &http.Transport{TLSClientConfig: tlsCfg, Proxy: http.ProxyFromEnvironment},
		},
	}, nil
}

// envelope is Veyron's usual ApiResponse wrapper.
type envelope struct {
	Status  int             `json:"status"`
	Success *bool           `json:"success"`
	Data    json.RawMessage `json:"data"`
	Error   *struct {
		Code    string `json:"code"`
		Message string `json:"message"`
	} `json:"error"`
}

func (c *Client) do(ctx context.Context, method, path string, query url.Values, body, out any) error {
	u := *c.base
	u.Path = strings.TrimRight(u.Path, "/") + path
	u.RawQuery = query.Encode()
	var rd io.Reader
	if body != nil {
		b, err := json.Marshal(body)
		if err != nil {
			return err
		}
		rd = bytes.NewReader(b)
	}
	req, err := http.NewRequestWithContext(ctx, method, u.String(), rd)
	if err != nil {
		return err
	}
	req.Header.Set("Authorization", "Bearer "+c.token)
	req.Header.Set("Accept", "application/json")
	req.Header.Set("User-Agent", c.userAgent)
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	resp, err := c.http.Do(req)
	if err != nil {
		// url.Error never contains headers, so the token cannot leak here.
		return fmt.Errorf("%s %s: %w", method, path, err)
	}
	defer resp.Body.Close()
	raw, err := io.ReadAll(io.LimitReader(resp.Body, 16<<20))
	if err != nil {
		return err
	}
	if resp.StatusCode < 200 || resp.StatusCode > 299 {
		return parseError(resp.StatusCode, raw)
	}
	if out == nil || len(bytes.TrimSpace(raw)) == 0 {
		return nil
	}
	// Prefer the envelope; fall back to the bare body.
	var env envelope
	if err := json.Unmarshal(raw, &env); err == nil && env.Success != nil {
		if !*env.Success {
			e := &APIError{Status: resp.StatusCode, Message: "request failed"}
			if env.Error != nil {
				e.Code, e.Message = env.Error.Code, env.Error.Message
			}
			return e
		}
		raw = env.Data
	}
	if err := json.Unmarshal(raw, out); err != nil {
		return fmt.Errorf("decoding %s %s response: %w", method, path, err)
	}
	return nil
}

func parseError(status int, raw []byte) error {
	e := &APIError{Status: status}
	var env struct {
		Error json.RawMessage `json:"error"`
	}
	if json.Unmarshal(raw, &env) == nil && len(env.Error) > 0 {
		var obj struct {
			Code    string `json:"code"`
			Message string `json:"message"`
		}
		var s string
		if json.Unmarshal(env.Error, &obj) == nil && (obj.Message != "" || obj.Code != "") {
			e.Code, e.Message = obj.Code, obj.Message
		} else if json.Unmarshal(env.Error, &s) == nil {
			e.Message = s
		}
	}
	if e.Message == "" {
		s := strings.TrimSpace(string(raw))
		if len(s) > 300 {
			s = s[:300] + "..."
		}
		if s == "" {
			s = http.StatusText(status)
		}
		e.Message = s
	}
	return e
}

// ---- machines ----

// VM is one row of GET /api/v1/vms (the machine list).
type VM struct {
	Name      string `json:"name"`
	Namespace string `json:"namespace"`
	Status    string `json:"status"`
	CPU       string `json:"cpu"`
	Memory    string `json:"memory"`
	Age       string `json:"age"`
	Ready     bool   `json:"ready"`
	Disk      string `json:"disk"`
	IP        string `json:"ip"`
	Node      string `json:"node"`
	Message   string `json:"message,omitempty"`
}

// CreateVMRequest is the subset of POST /api/v1/vms the provider sets.
type CreateVMRequest struct {
	Name         string `json:"name"`
	Namespace    string `json:"namespace,omitempty"`
	Template     string `json:"template,omitempty"`
	Profile      string `json:"profile,omitempty"`
	InstanceType string `json:"instance_type,omitempty"`
	CPUs         *int64 `json:"cpus,omitempty"`
	Memory       string `json:"memory,omitempty"`
	DiskSize     string `json:"disk_size,omitempty"`
	CloudInit    string `json:"cloud_init,omitempty"`
	Start        *bool  `json:"start,omitempty"`
}

// CreateVMResult is the data of a successful create.
type CreateVMResult struct {
	Message   string `json:"message"`
	Name      string `json:"name"`
	Namespace string `json:"namespace"`
	Started   bool   `json:"started"`
	// SSHPort is the host port forwarded to guest port 22, when Veyron picked one.
	SSHPort *int   `json:"ssh_port"`
	SSHUser string `json:"ssh_user"`
}

// ListVMs lists machines in a namespace.
func (c *Client) ListVMs(ctx context.Context, namespace string) ([]VM, error) {
	q := url.Values{}
	if namespace != "" {
		q.Set("namespace", namespace)
	}
	var out []VM
	if err := c.do(ctx, http.MethodGet, "/api/v1/vms", q, nil, &out); err != nil {
		return nil, err
	}
	return out, nil
}

// GetVM returns one machine. The API's detail route returns the raw Machine
// object, whose shape is not part of the OpenAPI document, so the provider reads
// the typed list row instead. A missing machine is a 404 APIError.
func (c *Client) GetVM(ctx context.Context, namespace, name string) (*VM, error) {
	vms, err := c.ListVMs(ctx, namespace)
	if err != nil {
		return nil, err
	}
	for i := range vms {
		if vms[i].Name == name && (vms[i].Namespace == "" || vms[i].Namespace == namespace) {
			v := vms[i]
			if v.Namespace == "" {
				v.Namespace = namespace
			}
			return &v, nil
		}
	}
	return nil, &APIError{Status: http.StatusNotFound, Code: "NOT_FOUND", Message: fmt.Sprintf("machine %s/%s not found", namespace, name)}
}

// CreateVM creates a machine. The call returns once the API has accepted it;
// the guest boots asynchronously.
func (c *Client) CreateVM(ctx context.Context, r CreateVMRequest) (*CreateVMResult, error) {
	var out CreateVMResult
	if err := c.do(ctx, http.MethodPost, "/api/v1/vms", nil, r, &out); err != nil {
		return nil, err
	}
	return &out, nil
}

// UpdateVM hot-plugs CPU and/or memory (PUT /api/v1/vms/:ns/:name).
func (c *Client) UpdateVM(ctx context.Context, namespace, name string, cpus *int64, memory string) error {
	body := map[string]any{}
	if cpus != nil {
		body["cpus"] = *cpus
	}
	if memory != "" {
		body["memory"] = memory
	}
	return c.do(ctx, http.MethodPut, vmPath(namespace, name), nil, body, nil)
}

// PowerVM calls start or stop.
func (c *Client) PowerVM(ctx context.Context, namespace, name, action string) error {
	if action != "start" && action != "stop" {
		return fmt.Errorf("unsupported power action %q", action)
	}
	return c.do(ctx, http.MethodPost, vmPath(namespace, name)+"/"+action, nil, nil, nil)
}

// DeleteVM deletes a machine. The API has no server-side dry run for this route.
func (c *Client) DeleteVM(ctx context.Context, namespace, name string) error {
	return c.do(ctx, http.MethodDelete, vmPath(namespace, name), nil, nil, nil)
}

func vmPath(ns, name string) string {
	return "/api/v1/vms/" + url.PathEscape(ns) + "/" + url.PathEscape(name)
}

// ---- nodes ----

// Node is one row of GET /api/v1/nodes.
type Node struct {
	Name              string   `json:"name"`
	Status            string   `json:"status"`
	Roles             []string `json:"roles"`
	CPUCapacity       string   `json:"cpu_capacity"`
	MemoryCapacity    string   `json:"memory_capacity"`
	CPUAllocatable    string   `json:"cpu_allocatable"`
	MemoryAllocatable string   `json:"memory_allocatable"`
	KubeletVersion    string   `json:"kubelet_version"`
	OSImage           string   `json:"os_image"`
	KernelVersion     string   `json:"kernel_version"`
	Unschedulable     bool     `json:"unschedulable"`
	VMCount           int64    `json:"vm_count"`
	Age               string   `json:"age"`
	// CPUPercent and MemoryPercent are live usage over allocatable; the API omits them when
	// metrics-server is not installed. The data source does not expose them (yet).
	CPUPercent    *float64 `json:"cpu_percent,omitempty"`
	MemoryPercent *float64 `json:"memory_percent,omitempty"`
}

// ListNodes lists cluster nodes.
func (c *Client) ListNodes(ctx context.Context) ([]Node, error) {
	var out []Node
	if err := c.do(ctx, http.MethodGet, "/api/v1/nodes", nil, nil, &out); err != nil {
		return nil, err
	}
	return out, nil
}

// ---- network attachment definitions ----

// NAD is a Multus NetworkAttachmentDefinition (GET /api/v1/network/nads).
type NAD struct {
	Name      string `json:"name"`
	Namespace string `json:"namespace"`
	Config    string `json:"config"`
}

// ListNADs lists NADs in a namespace ("" or "all" for every namespace). The API
// answers an empty list, not an error, when the cluster has no Multus CRD or the
// list fails; callers cannot tell those apart from "none".
func (c *Client) ListNADs(ctx context.Context, namespace string) ([]NAD, error) {
	q := url.Values{}
	if namespace != "" {
		q.Set("namespace", namespace)
	}
	var out []NAD
	if err := c.do(ctx, http.MethodGet, "/api/v1/network/nads", q, nil, &out); err != nil {
		return nil, err
	}
	return out, nil
}

// CreateNAD creates a NAD. Config is the CNI JSON; empty means the API's bridge
// stub built from Cidr.
func (c *Client) CreateNAD(ctx context.Context, namespace, name, config, cidr string) error {
	body := map[string]any{"name": name, "namespace": namespace}
	if config != "" {
		body["config"] = config
	}
	if cidr != "" {
		body["cidr"] = cidr
	}
	return c.do(ctx, http.MethodPost, "/api/v1/network/nads", nil, body, nil)
}

// DeleteNAD deletes a NAD.
func (c *Client) DeleteNAD(ctx context.Context, namespace, name string) error {
	return c.do(ctx, http.MethodDelete, "/api/v1/network/nads/"+url.PathEscape(namespace)+"/"+url.PathEscape(name), nil, nil, nil)
}
