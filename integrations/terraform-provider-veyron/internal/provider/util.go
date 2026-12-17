package provider

import (
	"context"
	"fmt"
	"strconv"
	"strings"
	"time"

	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/types"

	"github.com/zyvorai/veyron/integrations/terraform-provider-veyron/internal/client"
)

// pollInterval is how often async state is re-read; tests shorten it.
var pollInterval = 3 * time.Second

// parseTimeout parses a Go duration such as "5m"; empty means 5 minutes.
func parseTimeout(s string) (time.Duration, error) {
	if s == "" {
		return 5 * time.Minute, nil
	}
	d, err := time.ParseDuration(s)
	if err != nil || d <= 0 {
		return 0, fmt.Errorf("invalid duration %q (use for example \"5m\")", s)
	}
	return d, nil
}

var failedStatuses = map[string]bool{
	"failed": true, "error": true, "errorunschedulable": true, "crashloopbackoff": true,
	"errimagepull": true, "errimageneverpull": true, "imagepullbackoff": true,
}

func isFailedStatus(s string) bool { return failedStatuses[strings.ToLower(s)] }

func isRunningStatus(s string) bool { return strings.EqualFold(s, "running") }

// parseQuantity turns "4Gi", "4096Mi", "4 GiB", "4G" into bytes. ok is false when
// the text is not a quantity this provider understands.
func parseQuantity(s string) (int64, bool) {
	s = strings.TrimSpace(s)
	i := 0
	for i < len(s) && (s[i] >= '0' && s[i] <= '9' || s[i] == '.') {
		i++
	}
	if i == 0 {
		return 0, false
	}
	n, err := strconv.ParseFloat(s[:i], 64)
	if err != nil {
		return 0, false
	}
	unit := strings.ToLower(strings.TrimSpace(s[i:]))
	unit = strings.TrimSuffix(unit, "b")
	mult := map[string]float64{
		"": 1, "k": 1e3, "m": 1e6, "g": 1e9, "t": 1e12,
		"ki": 1 << 10, "mi": 1 << 20, "gi": 1 << 30, "ti": 1 << 40,
	}
	m, ok := mult[unit]
	if !ok {
		return 0, false
	}
	return int64(n * m), true
}

// sameQuantity is true when both parse and are equal, or neither parses and the text is equal.
func sameQuantity(a, b string) bool {
	x, okx := parseQuantity(a)
	y, oky := parseQuantity(b)
	if okx && oky {
		return x == y
	}
	return a == b
}

// leadingInt parses "4" or "4 vCPU" style CPU counts.
func leadingInt(s string) (int64, bool) {
	s = strings.TrimSpace(s)
	i := 0
	for i < len(s) && s[i] >= '0' && s[i] <= '9' {
		i++
	}
	if i == 0 {
		return 0, false
	}
	n, err := strconv.ParseInt(s[:i], 10, 64)
	return n, err == nil
}

// requiresReplaceUnlessStateNull forces replacement when a create-time-only
// attribute changes, but not when state holds no value for it. Such attributes
// cannot be read back from the API, so an imported resource has null state and
// adopts the configured value instead of being destroyed.
type requiresReplaceUnlessStateNull struct{}

func (requiresReplaceUnlessStateNull) Description(context.Context) string {
	return "Changing this value after creation replaces the resource, unless it was never recorded (import)."
}
func (m requiresReplaceUnlessStateNull) MarkdownDescription(ctx context.Context) string {
	return m.Description(ctx)
}
func (requiresReplaceUnlessStateNull) PlanModifyString(_ context.Context, req planmodifier.StringRequest, resp *planmodifier.StringResponse) {
	if req.State.Raw.IsNull() || req.StateValue.IsNull() || req.PlanValue.IsUnknown() {
		return
	}
	if !req.PlanValue.Equal(req.StateValue) {
		resp.RequiresReplace = true
	}
}

func replaceUnlessStateNull() planmodifier.String { return requiresReplaceUnlessStateNull{} }

func optString(v types.String) string {
	if v.IsNull() || v.IsUnknown() {
		return ""
	}
	return v.ValueString()
}

// waitVM polls until done(vm) is true, a failure status appears, or the timeout passes.
// It returns the last observed machine (nil if never seen).
func waitVM(ctx context.Context, c *client.Client, ns, name string, timeout time.Duration, done func(*client.VM) bool) (*client.VM, error) {
	ctx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	var last *client.VM
	for {
		vm, err := c.GetVM(ctx, ns, name)
		switch {
		case err == nil:
			last = vm
			if isFailedStatus(vm.Status) {
				return last, fmt.Errorf("machine %s/%s reports status %q: %s", ns, name, vm.Status, vm.Message)
			}
			if done(vm) {
				return last, nil
			}
		case client.IsNotFound(err):
			// Not visible yet, or already gone; the caller decides via done(nil).
			if done(nil) {
				return nil, nil
			}
		case ctx.Err() == nil:
			return last, err
		}
		select {
		case <-ctx.Done():
			return last, fmt.Errorf("timed out after %s waiting for machine %s/%s", timeout, ns, name)
		case <-time.After(pollInterval):
		}
	}
}
