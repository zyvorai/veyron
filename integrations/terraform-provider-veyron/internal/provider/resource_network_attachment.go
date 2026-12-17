package provider

import (
	"context"
	"encoding/json"
	"fmt"
	"strings"
	"time"

	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/booldefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/types"

	"github.com/zyvorai/veyron/integrations/terraform-provider-veyron/internal/client"
)

var (
	_ resource.Resource                = &nadResource{}
	_ resource.ResourceWithConfigure   = &nadResource{}
	_ resource.ResourceWithImportState = &nadResource{}
)

// NewNetworkAttachmentResource is the veyron_network_attachment factory.
func NewNetworkAttachmentResource() resource.Resource { return &nadResource{} }

type nadResource struct{ pd *providerData }

type nadModel struct {
	ID                 types.String `tfsdk:"id"`
	Name               types.String `tfsdk:"name"`
	Namespace          types.String `tfsdk:"namespace"`
	Config             types.String `tfsdk:"config"`
	CIDR               types.String `tfsdk:"cidr"`
	DeletionProtection types.Bool   `tfsdk:"deletion_protection"`
}

func (r *nadResource) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_network_attachment"
}

func (r *nadResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	replace := []planmodifier.String{stringplanmodifier.RequiresReplace()}
	resp.Schema = schema.Schema{
		Description: "A Multus NetworkAttachmentDefinition (POST /api/v1/network/nads). The API has no update route, so every change replaces it. Requires the Multus CRD on the cluster. Tested against a fake API, not verified against a live Veyron.",
		Attributes: map[string]schema.Attribute{
			"id":   schema.StringAttribute{Computed: true, Description: "namespace/name.", PlanModifiers: []planmodifier.String{stringplanmodifier.UseStateForUnknown()}},
			"name": schema.StringAttribute{Required: true, PlanModifiers: replace, Description: "Attachment name."},
			"namespace": schema.StringAttribute{
				Optional: true, Computed: true, Description: "Namespace; defaults to the provider's default_namespace.",
				PlanModifiers: []planmodifier.String{stringplanmodifier.RequiresReplace(), stringplanmodifier.UseStateForUnknown()},
			},
			"config": schema.StringAttribute{
				Optional: true, Computed: true, Description: "CNI JSON config. When omitted the API builds a bridge config from cidr and this holds the result.",
				PlanModifiers: []planmodifier.String{stringplanmodifier.UseStateForUnknown(), stringplanmodifier.RequiresReplace()},
			},
			"cidr": schema.StringAttribute{
				Optional: true, Description: "Subnet for the default bridge config (API default 10.244.100.0/24). Used only when config is omitted; not readable back.",
				PlanModifiers: []planmodifier.String{replaceUnlessStateNull()},
			},
			"deletion_protection": schema.BoolAttribute{
				Optional: true, Computed: true, Default: booldefault.StaticBool(true),
				Description: "The API has no dry run for DELETE /network/nads/:ns/:name. Destroy is refused while this is true; set it to false, apply, then destroy. Machines attached to it lose the network.",
			},
		},
	}
}

func (r *nadResource) Configure(_ context.Context, req resource.ConfigureRequest, resp *resource.ConfigureResponse) {
	if req.ProviderData == nil {
		return
	}
	pd, ok := req.ProviderData.(*providerData)
	if !ok {
		resp.Diagnostics.AddError("Unexpected provider data", fmt.Sprintf("got %T", req.ProviderData))
		return
	}
	r.pd = pd
}

func (r *nadResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan nadModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	ns := optString(plan.Namespace)
	if ns == "" {
		ns = r.pd.DefaultNamespace
	}
	name := plan.Name.ValueString()
	cfg := optString(plan.Config)
	if cfg != "" && !json.Valid([]byte(cfg)) {
		resp.Diagnostics.AddAttributeError(path.Root("config"), "Invalid CNI config", "config must be valid JSON.")
		return
	}
	if err := r.pd.Client.CreateNAD(ctx, ns, name, cfg, optString(plan.CIDR)); err != nil {
		resp.Diagnostics.AddError("Creating network attachment failed", err.Error())
		return
	}
	// Read back: creation is a single Kubernetes create, so it is visible at once or not at all.
	nad, err := r.find(ctx, ns, name)
	if err != nil {
		resp.Diagnostics.AddError("Network attachment not visible after create", err.Error())
		return
	}
	plan.ID = types.StringValue(ns + "/" + name)
	plan.Namespace = types.StringValue(ns)
	plan.Config = types.StringValue(nad.Config)
	resp.Diagnostics.Append(resp.State.Set(ctx, &plan)...)
}

func (r *nadResource) find(ctx context.Context, ns, name string) (*client.NAD, error) {
	list, err := r.pd.Client.ListNADs(ctx, ns)
	if err != nil {
		return nil, err
	}
	for i := range list {
		if list[i].Name == name && (list[i].Namespace == "" || list[i].Namespace == ns) {
			return &list[i], nil
		}
	}
	return nil, &client.APIError{Status: 404, Code: "NOT_FOUND", Message: fmt.Sprintf("network attachment %s/%s not found", ns, name)}
}

func (r *nadResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state nadModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	nad, err := r.find(ctx, state.Namespace.ValueString(), state.Name.ValueString())
	if client.IsNotFound(err) {
		resp.State.RemoveResource(ctx)
		return
	}
	if err != nil {
		resp.Diagnostics.AddError("Reading network attachment failed", err.Error())
		return
	}
	state.Config = types.StringValue(nad.Config)
	resp.Diagnostics.Append(resp.State.Set(ctx, &state)...)
}

// Update only ever changes deletion_protection (everything else replaces).
func (r *nadResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan nadModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, &plan)...)
}

func (r *nadResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state nadModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	ns, name := state.Namespace.ValueString(), state.Name.ValueString()
	if state.DeletionProtection.IsNull() || state.DeletionProtection.ValueBool() {
		resp.Diagnostics.AddError("Network attachment is protected from deletion",
			fmt.Sprintf("Refusing to delete %s/%s: deletion_protection is true. Set it to false, apply, then destroy. Machines attached to it lose the network.", ns, name))
		return
	}
	if err := r.pd.Client.DeleteNAD(ctx, ns, name); err != nil && !client.IsNotFound(err) {
		resp.Diagnostics.AddError("Deleting network attachment failed", err.Error())
		return
	}
	// Confirm it is gone (finalizers can delay it a moment).
	deadline := time.Now().Add(30 * time.Second)
	for {
		if _, err := r.find(ctx, ns, name); client.IsNotFound(err) {
			return
		}
		if time.Now().After(deadline) {
			resp.Diagnostics.AddError("Network attachment still present after delete", "It stays in state; run apply again later.")
			return
		}
		time.Sleep(pollInterval)
	}
}

func (r *nadResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	parts := strings.Split(req.ID, "/")
	if len(parts) != 2 || parts[0] == "" || parts[1] == "" {
		resp.Diagnostics.AddError("Invalid import ID", "Use namespace/name.")
		return
	}
	resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root("id"), req.ID)...)
	resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root("namespace"), parts[0])...)
	resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root("name"), parts[1])...)
	resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root("deletion_protection"), true)...)
}
