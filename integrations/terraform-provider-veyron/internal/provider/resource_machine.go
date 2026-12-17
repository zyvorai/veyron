package provider

import (
	"context"
	"fmt"
	"strings"
	"time"

	"github.com/hashicorp/terraform-plugin-framework/diag"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/booldefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/int64planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringdefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/types"

	"github.com/zyvorai/veyron/integrations/terraform-provider-veyron/internal/client"
)

var (
	_ resource.Resource                = &machineResource{}
	_ resource.ResourceWithConfigure   = &machineResource{}
	_ resource.ResourceWithImportState = &machineResource{}
)

// NewMachineResource is the veyron_machine factory.
func NewMachineResource() resource.Resource { return &machineResource{} }

type machineResource struct{ pd *providerData }

type machineModel struct {
	ID                 types.String `tfsdk:"id"`
	Name               types.String `tfsdk:"name"`
	Namespace          types.String `tfsdk:"namespace"`
	Template           types.String `tfsdk:"template"`
	Profile            types.String `tfsdk:"profile"`
	InstanceType       types.String `tfsdk:"instance_type"`
	DiskSize           types.String `tfsdk:"disk_size"`
	CloudInit          types.String `tfsdk:"cloud_init"`
	CPUs               types.Int64  `tfsdk:"cpus"`
	Memory             types.String `tfsdk:"memory"`
	Start              types.Bool   `tfsdk:"start"`
	WaitForReady       types.Bool   `tfsdk:"wait_for_ready"`
	WaitTimeout        types.String `tfsdk:"wait_timeout"`
	DeletionProtection types.Bool   `tfsdk:"deletion_protection"`
	Status             types.String `tfsdk:"status"`
	Ready              types.Bool   `tfsdk:"ready"`
	IP                 types.String `tfsdk:"ip"`
	Node               types.String `tfsdk:"node"`
	Message            types.String `tfsdk:"message"`
}

func (r *machineResource) Metadata(_ context.Context, req resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_machine"
}

func (r *machineResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	createOnly := "Set at creation only; changing it replaces the machine. Not readable from the API, so it is not drift-checked."
	resp.Schema = schema.Schema{
		Description: "A Veyron machine (POST /api/v1/vms). Creation is asynchronous: the API accepts the request and the guest boots later, so `status` and `ready` are observed values, not promises. Tested against a fake API, not verified against a live Veyron.",
		Attributes: map[string]schema.Attribute{
			"id": schema.StringAttribute{
				Computed:      true,
				Description:   "namespace/name.",
				PlanModifiers: []planmodifier.String{stringplanmodifier.UseStateForUnknown()},
			},
			"name": schema.StringAttribute{
				Required:      true,
				Description:   "Machine name (a Kubernetes name). Changing it replaces the machine.",
				PlanModifiers: []planmodifier.String{stringplanmodifier.RequiresReplace()},
			},
			"namespace": schema.StringAttribute{
				Optional:      true,
				Computed:      true,
				Description:   "Namespace. Defaults to the provider's default_namespace. Changing it replaces the machine.",
				PlanModifiers: []planmodifier.String{stringplanmodifier.RequiresReplace(), stringplanmodifier.UseStateForUnknown()},
			},
			"template": schema.StringAttribute{
				Optional: true, Description: "Template name. " + createOnly,
				PlanModifiers: []planmodifier.String{replaceUnlessStateNull()},
			},
			"profile": schema.StringAttribute{
				Optional: true, Description: "Resource profile name. " + createOnly,
				PlanModifiers: []planmodifier.String{replaceUnlessStateNull()},
			},
			"instance_type": schema.StringAttribute{
				Optional: true, Description: "Instance type such as u1.large. " + createOnly,
				PlanModifiers: []planmodifier.String{replaceUnlessStateNull()},
			},
			"disk_size": schema.StringAttribute{
				Optional: true, Description: "Root disk size such as 40Gi. " + createOnly,
				PlanModifiers: []planmodifier.String{replaceUnlessStateNull()},
			},
			"cloud_init": schema.StringAttribute{
				Optional: true, Sensitive: true, Description: "Cloud-init user data. Marked sensitive because it often carries keys. " + createOnly,
				PlanModifiers: []planmodifier.String{replaceUnlessStateNull()},
			},
			"cpus": schema.Int64Attribute{
				Optional: true, Computed: true,
				Description:   "vCPU count. Changing it hot-plugs through PUT /vms/:ns/:name; the API decides whether that applies live.",
				PlanModifiers: []planmodifier.Int64{int64planmodifier.UseStateForUnknown()},
			},
			"memory": schema.StringAttribute{
				Optional: true, Computed: true,
				Description:   "Memory such as 8Gi. Changing it hot-plugs like cpus.",
				PlanModifiers: []planmodifier.String{stringplanmodifier.UseStateForUnknown()},
			},
			"start": schema.BoolAttribute{
				Optional: true, Computed: true, Default: booldefault.StaticBool(true),
				Description: "Whether the machine should be powered on. Changing it calls the start or stop route.",
			},
			"wait_for_ready": schema.BoolAttribute{
				Optional: true, Computed: true, Default: booldefault.StaticBool(true),
				Description: "After create or power-on, poll until the API reports the machine Running and ready (or, for start = false, until it exists). On timeout the resource is kept and a warning is raised; a Failed status is an error.",
			},
			"wait_timeout": schema.StringAttribute{
				Optional: true, Computed: true, Default: stringdefault.StaticString("5m"),
				Description: "How long to wait, as a Go duration (for example 10m). Also bounds waiting for deletion.",
			},
			"deletion_protection": schema.BoolAttribute{
				Optional: true, Computed: true, Default: booldefault.StaticBool(true),
				Description: "The Veyron API has no server-side dry run or plan hash for DELETE /vms/:ns/:name; confirmation is a console dialog. This provider's equivalent: terraform plan is the dry run, and destroy is refused while this is true. Set it to false, apply, then destroy.",
			},
			"status": schema.StringAttribute{Computed: true, Description: "Last observed status (for example Running, Stopped). Updated on refresh."},
			"ready":  schema.BoolAttribute{Computed: true, Description: "Last observed readiness."},
			"ip":     schema.StringAttribute{Computed: true, Description: "Last observed IP. For user-mode networking this is the guest's private address."},
			"node":   schema.StringAttribute{Computed: true, Description: "Node the machine is scheduled on, when known."},
			"message": schema.StringAttribute{Computed: true,
				Description: "Veyron's own account of what is wrong or in progress (status.message), when present."},
		},
	}
}

func (r *machineResource) Configure(_ context.Context, req resource.ConfigureRequest, resp *resource.ConfigureResponse) {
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

// observe copies API-observed fields into the model. Configured values are kept
// unless refresh is true and the API disagrees (drift).
func observe(m *machineModel, vm *client.VM, refresh bool) {
	m.Status = types.StringValue(vm.Status)
	m.Ready = types.BoolValue(vm.Ready)
	m.IP = types.StringValue(vm.IP)
	m.Node = types.StringValue(vm.Node)
	m.Message = types.StringValue(vm.Message)
	if n, ok := leadingInt(vm.CPU); ok {
		if refresh || m.CPUs.IsNull() || m.CPUs.IsUnknown() {
			m.CPUs = types.Int64Value(n)
		}
	} else if m.CPUs.IsUnknown() {
		m.CPUs = types.Int64Null()
	}
	if vm.Memory != "" {
		if m.Memory.IsNull() || m.Memory.IsUnknown() || (refresh && !sameQuantity(m.Memory.ValueString(), vm.Memory)) {
			m.Memory = types.StringValue(vm.Memory)
		}
	} else if m.Memory.IsUnknown() {
		m.Memory = types.StringNull()
	}
	if refresh && (m.Start.IsNull() || m.Start.IsUnknown()) {
		m.Start = types.BoolValue(isRunningStatus(vm.Status))
	}
}

func (r *machineResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var plan machineModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	if resp.Diagnostics.HasError() {
		return
	}
	timeout, err := parseTimeout(plan.WaitTimeout.ValueString())
	if err != nil {
		resp.Diagnostics.AddAttributeError(path.Root("wait_timeout"), "Invalid wait_timeout", err.Error())
		return
	}
	ns := optString(plan.Namespace)
	if ns == "" {
		ns = r.pd.DefaultNamespace
	}
	name := plan.Name.ValueString()
	start := plan.Start.ValueBool()
	body := client.CreateVMRequest{
		Name: name, Namespace: ns,
		Template: optString(plan.Template), Profile: optString(plan.Profile),
		InstanceType: optString(plan.InstanceType), DiskSize: optString(plan.DiskSize),
		CloudInit: optString(plan.CloudInit), Memory: optString(plan.Memory), Start: &start,
	}
	if !plan.CPUs.IsNull() && !plan.CPUs.IsUnknown() {
		c := plan.CPUs.ValueInt64()
		body.CPUs = &c
	}
	if _, err := r.pd.Client.CreateVM(ctx, body); err != nil {
		resp.Diagnostics.AddError("Creating machine failed", err.Error())
		return
	}
	plan.Namespace = types.StringValue(ns)
	plan.ID = types.StringValue(ns + "/" + name)
	r.finishPower(ctx, &plan, ns, name, start, timeout, &resp.Diagnostics)
	resp.Diagnostics.Append(resp.State.Set(ctx, &plan)...)
}

// finishPower reads the machine once or waits for it, filling observed fields.
// A timeout is a warning (the machine exists); a Failed status is an error.
func (r *machineResource) finishPower(ctx context.Context, m *machineModel, ns, name string, wantRunning bool, timeout time.Duration, d *diag.Diagnostics) {
	m.Status, m.Ready, m.IP, m.Node, m.Message = types.StringValue("Unknown"), types.BoolValue(false), types.StringValue(""), types.StringValue(""), types.StringValue("")
	done := func(vm *client.VM) bool {
		if vm == nil {
			return false
		}
		if !wantRunning {
			return true
		}
		return isRunningStatus(vm.Status) && vm.Ready
	}
	var vm *client.VM
	var err error
	if m.WaitForReady.ValueBool() {
		vm, err = waitVM(ctx, r.pd.Client, ns, name, timeout, done)
	} else {
		vm, err = r.pd.Client.GetVM(ctx, ns, name)
		if client.IsNotFound(err) {
			err = nil
		}
	}
	if vm != nil {
		observe(m, vm, false)
	}
	if m.CPUs.IsUnknown() {
		m.CPUs = types.Int64Null()
	}
	if m.Memory.IsUnknown() {
		m.Memory = types.StringNull()
	}
	if err != nil {
		if vm != nil && isFailedStatus(vm.Status) {
			d.AddError("Machine failed", err.Error())
			return
		}
		d.AddWarning("Machine not confirmed ready", "The API accepted the request but the machine was not observed in the wanted state: "+err.Error()+". It is recorded as "+m.Status.ValueString()+"; the next refresh shows its real state.")
	}
}

func (r *machineResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var state machineModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	vm, err := r.pd.Client.GetVM(ctx, state.Namespace.ValueString(), state.Name.ValueString())
	if client.IsNotFound(err) {
		resp.State.RemoveResource(ctx)
		return
	}
	if err != nil {
		resp.Diagnostics.AddError("Reading machine failed", err.Error())
		return
	}
	observe(&state, vm, true)
	resp.Diagnostics.Append(resp.State.Set(ctx, &state)...)
}

func (r *machineResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var plan, state machineModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &plan)...)
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	timeout, err := parseTimeout(plan.WaitTimeout.ValueString())
	if err != nil {
		resp.Diagnostics.AddAttributeError(path.Root("wait_timeout"), "Invalid wait_timeout", err.Error())
		return
	}
	ns, name := state.Namespace.ValueString(), state.Name.ValueString()
	c := r.pd.Client

	var cpus *int64
	if !plan.CPUs.IsUnknown() && !plan.CPUs.IsNull() && !plan.CPUs.Equal(state.CPUs) {
		v := plan.CPUs.ValueInt64()
		cpus = &v
	}
	mem := ""
	if !plan.Memory.IsUnknown() && !plan.Memory.IsNull() && !plan.Memory.Equal(state.Memory) {
		mem = plan.Memory.ValueString()
	}
	if cpus != nil || mem != "" {
		if err := c.UpdateVM(ctx, ns, name, cpus, mem); err != nil {
			resp.Diagnostics.AddError("Updating machine failed", err.Error())
			return
		}
	}
	powerChanged := !plan.Start.Equal(state.Start)
	if powerChanged {
		action := "stop"
		if plan.Start.ValueBool() {
			action = "start"
		}
		if err := c.PowerVM(ctx, ns, name, action); err != nil {
			resp.Diagnostics.AddError("Changing power state failed", err.Error())
			return
		}
	}
	// Keep the configured values; refresh the observed ones.
	plan.ID = state.ID
	plan.Namespace = state.Namespace
	if powerChanged || cpus != nil || mem != "" {
		r.finishPower(ctx, &plan, ns, name, plan.Start.ValueBool(), timeout, &resp.Diagnostics)
	} else {
		plan.Status, plan.Ready, plan.IP, plan.Node, plan.Message = state.Status, state.Ready, state.IP, state.Node, state.Message
	}
	if plan.CPUs.IsUnknown() {
		plan.CPUs = state.CPUs
	}
	if plan.Memory.IsUnknown() {
		plan.Memory = state.Memory
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, &plan)...)
}

func (r *machineResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var state machineModel
	resp.Diagnostics.Append(req.State.Get(ctx, &state)...)
	if resp.Diagnostics.HasError() {
		return
	}
	ns, name := state.Namespace.ValueString(), state.Name.ValueString()
	if state.DeletionProtection.IsNull() || state.DeletionProtection.ValueBool() {
		resp.Diagnostics.AddError("Machine is protected from deletion",
			fmt.Sprintf("Refusing to delete machine %s/%s: deletion_protection is true. Veyron's DELETE route has no server-side dry run, so this is the explicit confirmation step. Set deletion_protection = false, run terraform apply, then destroy. Deleting removes the machine, its local disks and checkpoints; volume claims it uses are kept.", ns, name))
		return
	}
	timeout, err := parseTimeout(state.WaitTimeout.ValueString())
	if err != nil {
		timeout = 5 * time.Minute
	}
	if err := r.pd.Client.DeleteVM(ctx, ns, name); err != nil && !client.IsNotFound(err) {
		resp.Diagnostics.AddError("Deleting machine failed", err.Error())
		return
	}
	// Deletion is asynchronous (finalizers); wait until the machine is gone.
	_, err = waitVM(ctx, r.pd.Client, ns, name, timeout, func(vm *client.VM) bool { return vm == nil })
	if err != nil {
		resp.Diagnostics.AddError("Machine still present after delete", err.Error()+"; it stays in Terraform state, run apply again later.")
	}
}

func (r *machineResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	parts := strings.Split(req.ID, "/")
	if len(parts) != 2 || parts[0] == "" || parts[1] == "" {
		resp.Diagnostics.AddError("Invalid import ID", "Use namespace/name, for example: terraform import veyron_machine.web default/web")
		return
	}
	resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root("id"), req.ID)...)
	resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root("namespace"), parts[0])...)
	resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root("name"), parts[1])...)
	resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root("wait_for_ready"), true)...)
	resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root("wait_timeout"), "5m")...)
	resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root("deletion_protection"), true)...)
}
