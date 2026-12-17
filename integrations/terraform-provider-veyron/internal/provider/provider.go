// Package provider implements the Veyron Terraform provider.
package provider

import (
	"context"
	"os"

	"github.com/hashicorp/terraform-plugin-framework/datasource"
	"github.com/hashicorp/terraform-plugin-framework/provider"
	"github.com/hashicorp/terraform-plugin-framework/provider/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/types"

	"github.com/zyvorai/veyron/integrations/terraform-provider-veyron/internal/client"
)

var _ provider.Provider = &veyronProvider{}

type veyronProvider struct{ version string }

// New returns the provider factory.
func New(version string) func() provider.Provider {
	return func() provider.Provider { return &veyronProvider{version: version} }
}

// providerData is handed to every resource and data source.
type providerData struct {
	Client           *client.Client
	DefaultNamespace string
}

type providerModel struct {
	URL              types.String `tfsdk:"url"`
	Token            types.String `tfsdk:"token"`
	CABundle         types.String `tfsdk:"ca_bundle"`
	Insecure         types.Bool   `tfsdk:"insecure"`
	DefaultNamespace types.String `tfsdk:"default_namespace"`
}

func (p *veyronProvider) Metadata(_ context.Context, _ provider.MetadataRequest, resp *provider.MetadataResponse) {
	resp.TypeName = "veyron"
	resp.Version = p.version
}

func (p *veyronProvider) Schema(_ context.Context, _ provider.SchemaRequest, resp *provider.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "Manage Veyron machines and network attachments. Tested against a fake API, not verified against a live Veyron.",
		Attributes: map[string]schema.Attribute{
			"url": schema.StringAttribute{
				Optional:    true,
				Description: "Base URL of the Veyron API, for example https://veyron.example.com. Defaults to the VEYRON_URL environment variable.",
			},
			"token": schema.StringAttribute{
				Optional:    true,
				Sensitive:   true,
				Description: "Bearer token (API key or JWT). Defaults to the VEYRON_TOKEN environment variable. Never logged.",
			},
			"ca_bundle": schema.StringAttribute{
				Optional:    true,
				Description: "PEM text or a path to a PEM file with the CA certificates to trust for the Veyron API. Defaults to VEYRON_CA_BUNDLE.",
			},
			"insecure": schema.BoolAttribute{
				Optional:    true,
				Description: "Skip TLS certificate verification. Off by default; also VEYRON_INSECURE=1. Prefer ca_bundle.",
			},
			"default_namespace": schema.StringAttribute{
				Optional:    true,
				Description: "Namespace used when a resource or data source does not set one. Defaults to \"default\".",
			},
		},
	}
}

func (p *veyronProvider) Configure(ctx context.Context, req provider.ConfigureRequest, resp *provider.ConfigureResponse) {
	var cfg providerModel
	resp.Diagnostics.Append(req.Config.Get(ctx, &cfg)...)
	if resp.Diagnostics.HasError() {
		return
	}
	if cfg.URL.IsUnknown() || cfg.Token.IsUnknown() || cfg.CABundle.IsUnknown() || cfg.Insecure.IsUnknown() || cfg.DefaultNamespace.IsUnknown() {
		resp.Diagnostics.AddError("Unknown provider configuration",
			"The provider cannot be configured while url, token, ca_bundle, insecure or default_namespace are unknown. Set them from variables or environment variables.")
		return
	}
	pick := func(v types.String, env string) string {
		if !v.IsNull() && v.ValueString() != "" {
			return v.ValueString()
		}
		return os.Getenv(env)
	}
	insecure := os.Getenv("VEYRON_INSECURE") == "1"
	if !cfg.Insecure.IsNull() {
		insecure = cfg.Insecure.ValueBool()
	}
	ns := cfg.DefaultNamespace.ValueString()
	if ns == "" {
		ns = "default"
	}
	c, err := client.New(client.Config{
		URL:       pick(cfg.URL, "VEYRON_URL"),
		Token:     pick(cfg.Token, "VEYRON_TOKEN"),
		CABundle:  pick(cfg.CABundle, "VEYRON_CA_BUNDLE"),
		Insecure:  insecure,
		UserAgent: "terraform-provider-veyron/" + p.version,
	})
	if err != nil {
		resp.Diagnostics.AddError("Invalid Veyron provider configuration", err.Error())
		return
	}
	pd := &providerData{Client: c, DefaultNamespace: ns}
	resp.ResourceData = pd
	resp.DataSourceData = pd
}

func (p *veyronProvider) Resources(_ context.Context) []func() resource.Resource {
	return []func() resource.Resource{NewMachineResource, NewNetworkAttachmentResource}
}

func (p *veyronProvider) DataSources(_ context.Context) []func() datasource.DataSource {
	return []func() datasource.DataSource{NewMachineDataSource, NewMachinesDataSource, NewNodesDataSource}
}
