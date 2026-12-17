package provider

import (
	"fmt"
	"os"
	"os/exec"
	"regexp"
	"strings"
	"testing"
	"time"

	"github.com/hashicorp/terraform-plugin-framework/providerserver"
	"github.com/hashicorp/terraform-plugin-go/tfprotov6"
	"github.com/hashicorp/terraform-plugin-testing/helper/resource"
	"github.com/hashicorp/terraform-plugin-testing/terraform"

	"github.com/zyvorai/veyron/integrations/terraform-provider-veyron/internal/fakeapi"
)

const testToken = "tok-for-tests-only"

var protoFactories = map[string]func() (tfprotov6.ProviderServer, error){
	"veyron": providerserver.NewProtocol6WithError(New("test")()),
}

// These tests drive a real terraform/tofu binary against the provider and an
// httptest fake of the Veyron API. They do not touch any real cluster.
func requireCLI(t *testing.T) {
	t.Helper()
	pollInterval = 10 * time.Millisecond
	if p := os.Getenv("TF_ACC_TERRAFORM_PATH"); p != "" {
		return
	}
	for _, bin := range []string{"terraform", "tofu"} {
		if p, err := exec.LookPath(bin); err == nil {
			t.Setenv("TF_ACC_TERRAFORM_PATH", p)
			if bin == "tofu" {
				t.Setenv("TF_ACC_PROVIDER_NAMESPACE", "hashicorp")
				t.Setenv("TF_ACC_PROVIDER_HOST", "registry.opentofu.org")
			}
			return
		}
	}
	t.Skip("neither terraform nor tofu on PATH")
}

func providerCfg(f *fakeapi.Fake) string {
	// The token comes from the environment on purpose: it must never be in HCL.
	return fmt.Sprintf(`provider "veyron" { url = %q }
`, f.Server.URL)
}

func newFake(t *testing.T) *fakeapi.Fake {
	requireCLI(t)
	t.Setenv("VEYRON_TOKEN", testToken)
	f := fakeapi.New(testToken)
	t.Cleanup(f.Close)
	return f
}

func machineHCL(f *fakeapi.Fake, extra string) string {
	return providerCfg(f) + `
resource "veyron_machine" "web" {
  name      = "web"
  namespace = "nc-test"
  cpus      = 2
  memory    = "4Gi"
` + extra + `
}
`
}

func TestMachineLifecycle(t *testing.T) {
	f := newFake(t)
	resource.UnitTest(t, resource.TestCase{
		ProtoV6ProviderFactories: protoFactories,
		Steps: []resource.TestStep{
			{
				Config: machineHCL(f, `deletion_protection = false`),
				Check: resource.ComposeAggregateTestCheckFunc(
					resource.TestCheckResourceAttr("veyron_machine.web", "id", "nc-test/web"),
					// wait_for_ready defaults to true: the async Pending -> Running is awaited.
					resource.TestCheckResourceAttr("veyron_machine.web", "status", "Running"),
					resource.TestCheckResourceAttr("veyron_machine.web", "ready", "true"),
					resource.TestCheckResourceAttr("veyron_machine.web", "ip", "10.0.0.9"),
				),
			},
			{ // no-op plan after apply
				Config:   machineHCL(f, `deletion_protection = false`),
				PlanOnly: true,
			},
			{ // hot-plug update in place
				Config: strings.Replace(machineHCL(f, `deletion_protection = false`), "cpus      = 2", "cpus      = 4", 1),
				Check: resource.ComposeAggregateTestCheckFunc(
					resource.TestCheckResourceAttr("veyron_machine.web", "cpus", "4"),
					func(*terraform.State) error {
						if f.Count("PUT", "/api/v1/vms/nc-test/web") != 1 {
							return fmt.Errorf("expected exactly one PUT")
						}
						return nil
					},
				),
			},
			{ // power off in place
				Config: strings.Replace(machineHCL(f, `deletion_protection = false`), "deletion_protection = false", "deletion_protection = false\n  start = false", 1),
				Check: resource.ComposeAggregateTestCheckFunc(
					resource.TestCheckResourceAttr("veyron_machine.web", "status", "Stopped"),
					resource.TestCheckResourceAttr("veyron_machine.web", "start", "false"),
				),
			},
			{ // import by namespace/name
				ResourceName:            "veyron_machine.web",
				ImportState:             true,
				ImportStateId:           "nc-test/web",
				ImportStateVerify:       true,
				ImportStateVerifyIgnore: []string{"start", "wait_for_ready", "wait_timeout", "deletion_protection", "cloud_init"},
			},
		},
	})
	if f.Count("DELETE", "/api/v1/vms/nc-test/web") != 1 {
		t.Fatalf("destroy must call DELETE once; log: %+v", f.Requests())
	}
	// Every request carried the bearer token; none carried it anywhere but the header.
	for _, r := range f.Requests() {
		if r.Auth != "Bearer "+testToken {
			t.Fatalf("request without token: %+v", r)
		}
		if strings.Contains(r.Body, testToken) || strings.Contains(r.RawQuery, testToken) || strings.Contains(r.Path, testToken) {
			t.Fatalf("token leaked into request: %+v", r)
		}
	}
}

func TestMachineDeletionProtection(t *testing.T) {
	f := newFake(t)
	resource.UnitTest(t, resource.TestCase{
		ProtoV6ProviderFactories: protoFactories,
		Steps: []resource.TestStep{
			{Config: machineHCL(f, ``)}, // default protection = true
			{ // destroy while protected must be refused, and must not call DELETE
				Config:      providerCfg(f),
				Destroy:     true,
				ExpectError: regexp.MustCompile(`protected from deletion`),
			},
			{ // lift protection, then the destroy at test end succeeds
				Config: machineHCL(f, `deletion_protection = false`),
			},
		},
	})
	if n := f.Count("DELETE", "/api/v1/vms/"); n != 1 {
		t.Fatalf("expected exactly one DELETE (after protection lifted), got %d", n)
	}
}

func TestMachineDriftAndExternalDelete(t *testing.T) {
	f := newFake(t)
	resource.UnitTest(t, resource.TestCase{
		ProtoV6ProviderFactories: protoFactories,
		Steps: []resource.TestStep{
			{Config: machineHCL(f, `deletion_protection = false`)},
			{ // status changed outside Terraform is picked up on refresh
				PreConfig: func() { f.SetStatus("nc-test", "web", "Failed", false) },
				Config:    machineHCL(f, `deletion_protection = false`),
				Check:     resource.TestCheckResourceAttr("veyron_machine.web", "status", "Failed"),
			},
			{ // machine removed outside Terraform: refresh drops it, apply recreates
				PreConfig: func() { f.Remove("nc-test", "web") },
				Config:    machineHCL(f, `deletion_protection = false`),
				Check:     resource.TestCheckResourceAttr("veyron_machine.web", "status", "Running"),
			},
		},
	})
}

func TestMachineAsyncFailureAndTimeout(t *testing.T) {
	t.Run("failed status is an error", func(t *testing.T) {
		f := newFake(t)
		f.FailCreateStatus = "ErrorUnschedulable"
		resource.UnitTest(t, resource.TestCase{
			ProtoV6ProviderFactories: protoFactories,
			Steps: []resource.TestStep{{
				Config:      machineHCL(f, `deletion_protection = false`),
				ExpectError: regexp.MustCompile(`(?s)Machine failed.*ErrorUnschedulable`),
			}},
		})
	})
	t.Run("timeout keeps the machine and warns", func(t *testing.T) {
		f := newFake(t)
		f.NeverReady = true
		resource.UnitTest(t, resource.TestCase{
			ProtoV6ProviderFactories: protoFactories,
			Steps: []resource.TestStep{{
				Config: machineHCL(f, "deletion_protection = false\n  wait_timeout = \"300ms\""),
				Check: resource.ComposeAggregateTestCheckFunc(
					resource.TestCheckResourceAttr("veyron_machine.web", "status", "Pending"),
					resource.TestCheckResourceAttr("veyron_machine.web", "ready", "false"),
				),
			}},
		})
	})
	t.Run("wait_for_ready=false returns right after accept", func(t *testing.T) {
		f := newFake(t)
		resource.UnitTest(t, resource.TestCase{
			ProtoV6ProviderFactories: protoFactories,
			Steps: []resource.TestStep{{
				Config: machineHCL(f, "deletion_protection = false\n  wait_for_ready = false"),
				Check:  resource.TestCheckResourceAttr("veyron_machine.web", "status", "Pending"),
			}},
		})
	})
}

func TestMachineConflictAndBadToken(t *testing.T) {
	f := newFake(t)
	f.Seed("nc-test", "web")
	resource.UnitTest(t, resource.TestCase{
		ProtoV6ProviderFactories: protoFactories,
		Steps: []resource.TestStep{{
			Config:      machineHCL(f, `deletion_protection = false`),
			ExpectError: regexp.MustCompile(`VM_EXISTS`),
		}},
	})
	t.Setenv("VEYRON_TOKEN", "wrong")
	resource.UnitTest(t, resource.TestCase{
		ProtoV6ProviderFactories: protoFactories,
		Steps: []resource.TestStep{{
			Config:      `data "veyron_nodes" "n" {}` + "\n" + providerCfg(f),
			ExpectError: regexp.MustCompile(`401 UNAUTHORIZED`),
		}},
	})
}

func TestProviderConfigErrors(t *testing.T) {
	requireCLI(t)
	t.Setenv("VEYRON_TOKEN", "")
	t.Setenv("VEYRON_URL", "")
	resource.UnitTest(t, resource.TestCase{
		ProtoV6ProviderFactories: protoFactories,
		Steps: []resource.TestStep{{
			Config:      `provider "veyron" {}` + "\n" + `data "veyron_nodes" "n" {}`,
			ExpectError: regexp.MustCompile(`Veyron URL is empty`),
		}},
	})
}

func TestNetworkAttachmentLifecycle(t *testing.T) {
	f := newFake(t)
	hcl := func(prot string) string {
		return providerCfg(f) + fmt.Sprintf(`
resource "veyron_network_attachment" "lab" {
  name                = "lab"
  namespace           = "nc-test"
  cidr                = "10.77.0.0/24"
  deletion_protection = %s
}
`, prot)
	}
	resource.UnitTest(t, resource.TestCase{
		ProtoV6ProviderFactories: protoFactories,
		Steps: []resource.TestStep{
			{
				Config: hcl("true"),
				Check: resource.ComposeAggregateTestCheckFunc(
					resource.TestCheckResourceAttr("veyron_network_attachment.lab", "id", "nc-test/lab"),
					resource.TestMatchResourceAttr("veyron_network_attachment.lab", "config", regexp.MustCompile(`10\.77\.0\.0/24`)),
				),
			},
			{Config: hcl("true"), Destroy: true, ExpectError: regexp.MustCompile(`protected from deletion`)},
			{Config: hcl("false")}, // in-place, no API call
			{
				ResourceName:            "veyron_network_attachment.lab",
				ImportState:             true,
				ImportStateId:           "nc-test/lab",
				ImportStateVerify:       true,
				ImportStateVerifyIgnore: []string{"cidr", "deletion_protection"},
			},
		},
	})
	if f.Count("DELETE", "/api/v1/network/nads/nc-test/lab") != 1 {
		t.Fatalf("expected one NAD delete")
	}
}

func TestNetworkAttachmentInvalidConfig(t *testing.T) {
	f := newFake(t)
	resource.UnitTest(t, resource.TestCase{
		ProtoV6ProviderFactories: protoFactories,
		Steps: []resource.TestStep{{
			Config: providerCfg(f) + `resource "veyron_network_attachment" "x" {
  name   = "x"
  config = "not json"
}`,
			ExpectError: regexp.MustCompile(`valid JSON`),
		}},
	})
}

func TestDataSources(t *testing.T) {
	f := newFake(t)
	f.Seed("nc-test", "web-1")
	f.Seed("nc-test", "web-2")
	f.Seed("nc-test", "db-1")
	f.SetStatus("nc-test", "db-1", "Stopped", false)
	f.Seed("other", "x")
	resource.UnitTest(t, resource.TestCase{
		ProtoV6ProviderFactories: protoFactories,
		Steps: []resource.TestStep{{
			Config: providerCfg(f) + `
data "veyron_machine" "one" {
  name      = "web-1"
  namespace = "nc-test"
}
data "veyron_machines" "all" { namespace = "nc-test" }
data "veyron_machines" "web" {
  namespace   = "nc-test"
  name_prefix = "web"
}
data "veyron_machines" "stopped" {
  namespace = "nc-test"
  status    = "stopped"
}
data "veyron_nodes" "n" {}
`,
			Check: resource.ComposeAggregateTestCheckFunc(
				resource.TestCheckResourceAttr("data.veyron_machine.one", "id", "nc-test/web-1"),
				resource.TestCheckResourceAttr("data.veyron_machine.one", "cpus", "2"),
				resource.TestCheckResourceAttr("data.veyron_machine.one", "status", "Running"),
				resource.TestCheckResourceAttr("data.veyron_machines.all", "names.#", "3"),
				resource.TestCheckResourceAttr("data.veyron_machines.web", "names.#", "2"),
				resource.TestCheckResourceAttr("data.veyron_machines.stopped", "names.0", "db-1"),
				resource.TestCheckResourceAttr("data.veyron_nodes.n", "names.0", "nc-node-1"),
				resource.TestCheckResourceAttr("data.veyron_nodes.n", "nodes.0.vm_count", "1"),
				resource.TestCheckResourceAttr("data.veyron_nodes.n", "nodes.0.roles.0", "control-plane"),
			),
		}},
	})
}

func TestDataSourceMachineMissing(t *testing.T) {
	f := newFake(t)
	resource.UnitTest(t, resource.TestCase{
		ProtoV6ProviderFactories: protoFactories,
		Steps: []resource.TestStep{{
			Config:      providerCfg(f) + `data "veyron_machine" "m" { name = "ghost" }`,
			ExpectError: regexp.MustCompile(`not found`),
		}},
	})
}
