package provider

import (
	"context"
	"fmt"
	"strings"

	"github.com/hashicorp/terraform-plugin-framework/attr"
	"github.com/hashicorp/terraform-plugin-framework/datasource"
	"github.com/hashicorp/terraform-plugin-framework/datasource/schema"
	"github.com/hashicorp/terraform-plugin-framework/types"
	"github.com/hashicorp/terraform-plugin-framework/types/basetypes"

	"github.com/zyvorai/veyron/integrations/terraform-provider-veyron/internal/client"
)

var (
	_ datasource.DataSourceWithConfigure = &machineDS{}
	_ datasource.DataSourceWithConfigure = &machinesDS{}
	_ datasource.DataSourceWithConfigure = &nodesDS{}
)

func NewMachineDataSource() datasource.DataSource  { return &machineDS{} }
func NewMachinesDataSource() datasource.DataSource { return &machinesDS{} }
func NewNodesDataSource() datasource.DataSource    { return &nodesDS{} }

func dsData(req datasource.ConfigureRequest, resp *datasource.ConfigureResponse) *providerData {
	if req.ProviderData == nil {
		return nil
	}
	pd, ok := req.ProviderData.(*providerData)
	if !ok {
		resp.Diagnostics.AddError("Unexpected provider data", fmt.Sprintf("got %T", req.ProviderData))
	}
	return pd
}

// ---- machine attribute types shared by the single and list data sources ----

var machineAttrTypes = map[string]attr.Type{
	"id": types.StringType, "name": types.StringType, "namespace": types.StringType,
	"status": types.StringType, "ready": types.BoolType, "cpus": types.Int64Type,
	"memory": types.StringType, "disk": types.StringType, "ip": types.StringType,
	"node": types.StringType, "message": types.StringType,
}

func machineObject(vm client.VM, ns string) types.Object {
	if vm.Namespace != "" {
		ns = vm.Namespace
	}
	cpus := types.Int64Null()
	if n, ok := leadingInt(vm.CPU); ok {
		cpus = types.Int64Value(n)
	}
	return types.ObjectValueMust(machineAttrTypes, map[string]attr.Value{
		"id": types.StringValue(ns + "/" + vm.Name), "name": types.StringValue(vm.Name), "namespace": types.StringValue(ns),
		"status": types.StringValue(vm.Status), "ready": types.BoolValue(vm.Ready), "cpus": cpus,
		"memory": types.StringValue(vm.Memory), "disk": types.StringValue(vm.Disk), "ip": types.StringValue(vm.IP),
		"node": types.StringValue(vm.Node), "message": types.StringValue(vm.Message),
	})
}

func observedMachineAttrs() map[string]schema.Attribute {
	return map[string]schema.Attribute{
		"id":      schema.StringAttribute{Computed: true, Description: "namespace/name."},
		"status":  schema.StringAttribute{Computed: true, Description: "Observed status."},
		"ready":   schema.BoolAttribute{Computed: true, Description: "Observed readiness."},
		"cpus":    schema.Int64Attribute{Computed: true, Description: "vCPUs, when the API reports a number."},
		"memory":  schema.StringAttribute{Computed: true, Description: "Memory as reported."},
		"disk":    schema.StringAttribute{Computed: true, Description: "Disk as reported."},
		"ip":      schema.StringAttribute{Computed: true, Description: "IP as reported."},
		"node":    schema.StringAttribute{Computed: true, Description: "Node, when known."},
		"message": schema.StringAttribute{Computed: true, Description: "status.message, when present."},
	}
}

// ---- veyron_machine ----

type machineDS struct{ pd *providerData }

type machineDSModel struct {
	ID        types.String `tfsdk:"id"`
	Name      types.String `tfsdk:"name"`
	Namespace types.String `tfsdk:"namespace"`
	Status    types.String `tfsdk:"status"`
	Ready     types.Bool   `tfsdk:"ready"`
	CPUs      types.Int64  `tfsdk:"cpus"`
	Memory    types.String `tfsdk:"memory"`
	Disk      types.String `tfsdk:"disk"`
	IP        types.String `tfsdk:"ip"`
	Node      types.String `tfsdk:"node"`
	Message   types.String `tfsdk:"message"`
}

func (d *machineDS) Metadata(_ context.Context, req datasource.MetadataRequest, resp *datasource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_machine"
}

func (d *machineDS) Schema(_ context.Context, _ datasource.SchemaRequest, resp *datasource.SchemaResponse) {
	attrs := observedMachineAttrs()
	attrs["name"] = schema.StringAttribute{Required: true, Description: "Machine name."}
	attrs["namespace"] = schema.StringAttribute{Optional: true, Computed: true, Description: "Namespace; defaults to the provider's default_namespace."}
	resp.Schema = schema.Schema{Description: "Look up one machine. Values are a snapshot of what the API reports now.", Attributes: attrs}
}

func (d *machineDS) Configure(_ context.Context, req datasource.ConfigureRequest, resp *datasource.ConfigureResponse) {
	d.pd = dsData(req, resp)
}

func (d *machineDS) Read(ctx context.Context, req datasource.ReadRequest, resp *datasource.ReadResponse) {
	var m machineDSModel
	resp.Diagnostics.Append(req.Config.Get(ctx, &m)...)
	if resp.Diagnostics.HasError() {
		return
	}
	ns := optString(m.Namespace)
	if ns == "" {
		ns = d.pd.DefaultNamespace
	}
	vm, err := d.pd.Client.GetVM(ctx, ns, m.Name.ValueString())
	if err != nil {
		resp.Diagnostics.AddError("Reading machine failed", err.Error())
		return
	}
	o := machineObject(*vm, ns)
	resp.Diagnostics.Append(o.As(ctx, &m, basetypes.ObjectAsOptions{})...)
	resp.Diagnostics.Append(resp.State.Set(ctx, &m)...)
}

// ---- veyron_machines ----

type machinesDS struct{ pd *providerData }

type machinesDSModel struct {
	ID         types.String `tfsdk:"id"`
	Namespace  types.String `tfsdk:"namespace"`
	NamePrefix types.String `tfsdk:"name_prefix"`
	Status     types.String `tfsdk:"status"`
	Machines   types.List   `tfsdk:"machines"`
	Names      types.List   `tfsdk:"names"`
}

func (d *machinesDS) Metadata(_ context.Context, req datasource.MetadataRequest, resp *datasource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_machines"
}

func (d *machinesDS) Schema(_ context.Context, _ datasource.SchemaRequest, resp *datasource.SchemaResponse) {
	nested := observedMachineAttrs()
	nested["name"] = schema.StringAttribute{Computed: true, Description: "Machine name."}
	nested["namespace"] = schema.StringAttribute{Computed: true, Description: "Namespace."}
	resp.Schema = schema.Schema{
		Description: "List machines in a namespace, optionally filtered. Values are a snapshot.",
		Attributes: map[string]schema.Attribute{
			"id":          schema.StringAttribute{Computed: true, Description: "The namespace queried."},
			"namespace":   schema.StringAttribute{Optional: true, Description: "Namespace; defaults to the provider's default_namespace."},
			"name_prefix": schema.StringAttribute{Optional: true, Description: "Only machines whose name starts with this."},
			"status":      schema.StringAttribute{Optional: true, Description: "Only machines with this status (case-insensitive), for example Running."},
			"machines":    schema.ListNestedAttribute{Computed: true, NestedObject: schema.NestedAttributeObject{Attributes: nested}},
			"names":       schema.ListAttribute{Computed: true, ElementType: types.StringType},
		},
	}
}

func (d *machinesDS) Configure(_ context.Context, req datasource.ConfigureRequest, resp *datasource.ConfigureResponse) {
	d.pd = dsData(req, resp)
}

func (d *machinesDS) Read(ctx context.Context, req datasource.ReadRequest, resp *datasource.ReadResponse) {
	var m machinesDSModel
	resp.Diagnostics.Append(req.Config.Get(ctx, &m)...)
	if resp.Diagnostics.HasError() {
		return
	}
	ns := optString(m.Namespace)
	if ns == "" {
		ns = d.pd.DefaultNamespace
	}
	vms, err := d.pd.Client.ListVMs(ctx, ns)
	if err != nil {
		resp.Diagnostics.AddError("Listing machines failed", err.Error())
		return
	}
	prefix, status := optString(m.NamePrefix), optString(m.Status)
	objs := []attr.Value{}
	names := []attr.Value{}
	for _, vm := range vms {
		if prefix != "" && !strings.HasPrefix(vm.Name, prefix) {
			continue
		}
		if status != "" && !strings.EqualFold(vm.Status, status) {
			continue
		}
		objs = append(objs, machineObject(vm, ns))
		names = append(names, types.StringValue(vm.Name))
	}
	m.ID = types.StringValue(ns)
	m.Namespace = types.StringValue(ns)
	m.Machines = types.ListValueMust(types.ObjectType{AttrTypes: machineAttrTypes}, objs)
	m.Names = types.ListValueMust(types.StringType, names)
	resp.Diagnostics.Append(resp.State.Set(ctx, &m)...)
}

// ---- veyron_nodes ----

type nodesDS struct{ pd *providerData }

var nodeAttrTypes = map[string]attr.Type{
	"name": types.StringType, "status": types.StringType, "roles": types.ListType{ElemType: types.StringType},
	"cpu_capacity": types.StringType, "memory_capacity": types.StringType,
	"cpu_allocatable": types.StringType, "memory_allocatable": types.StringType,
	"kubelet_version": types.StringType, "os_image": types.StringType, "kernel_version": types.StringType,
	"unschedulable": types.BoolType, "vm_count": types.Int64Type,
}

type nodesDSModel struct {
	ID    types.String `tfsdk:"id"`
	Nodes types.List   `tfsdk:"nodes"`
	Names types.List   `tfsdk:"names"`
}

func (d *nodesDS) Metadata(_ context.Context, req datasource.MetadataRequest, resp *datasource.MetadataResponse) {
	resp.TypeName = req.ProviderTypeName + "_nodes"
}

func (d *nodesDS) Schema(_ context.Context, _ datasource.SchemaRequest, resp *datasource.SchemaResponse) {
	s := func(desc string) schema.Attribute { return schema.StringAttribute{Computed: true, Description: desc} }
	resp.Schema = schema.Schema{
		Description: "List cluster nodes (GET /api/v1/nodes). A snapshot. The API also returns `age` and, with metrics-server, `cpu_percent` and `memory_percent`; this data source does not expose them.",
		Attributes: map[string]schema.Attribute{
			"id": schema.StringAttribute{Computed: true, Description: "Always \"nodes\"."},
			"nodes": schema.ListNestedAttribute{Computed: true, NestedObject: schema.NestedAttributeObject{Attributes: map[string]schema.Attribute{
				"name": s("Node name."), "status": s("Node status."),
				"roles":        schema.ListAttribute{Computed: true, ElementType: types.StringType},
				"cpu_capacity": s("CPU capacity."), "memory_capacity": s("Memory capacity."),
				"cpu_allocatable": s("Allocatable CPU."), "memory_allocatable": s("Allocatable memory."),
				"kubelet_version": s("Kubelet version."), "os_image": s("OS image."), "kernel_version": s("Kernel version."),
				"unschedulable": schema.BoolAttribute{Computed: true, Description: "True when cordoned."},
				"vm_count":      schema.Int64Attribute{Computed: true, Description: "Machine instances scheduled on the node."},
			}}},
			"names": schema.ListAttribute{Computed: true, ElementType: types.StringType},
		},
	}
}

func (d *nodesDS) Configure(_ context.Context, req datasource.ConfigureRequest, resp *datasource.ConfigureResponse) {
	d.pd = dsData(req, resp)
}

func (d *nodesDS) Read(ctx context.Context, _ datasource.ReadRequest, resp *datasource.ReadResponse) {
	nodes, err := d.pd.Client.ListNodes(ctx)
	if err != nil {
		resp.Diagnostics.AddError("Listing nodes failed", err.Error())
		return
	}
	objs := []attr.Value{}
	names := []attr.Value{}
	for _, n := range nodes {
		roles := []attr.Value{}
		for _, r := range n.Roles {
			roles = append(roles, types.StringValue(r))
		}
		objs = append(objs, types.ObjectValueMust(nodeAttrTypes, map[string]attr.Value{
			"name": types.StringValue(n.Name), "status": types.StringValue(n.Status),
			"roles":        types.ListValueMust(types.StringType, roles),
			"cpu_capacity": types.StringValue(n.CPUCapacity), "memory_capacity": types.StringValue(n.MemoryCapacity),
			"cpu_allocatable": types.StringValue(n.CPUAllocatable), "memory_allocatable": types.StringValue(n.MemoryAllocatable),
			"kubelet_version": types.StringValue(n.KubeletVersion), "os_image": types.StringValue(n.OSImage),
			"kernel_version": types.StringValue(n.KernelVersion),
			"unschedulable":  types.BoolValue(n.Unschedulable), "vm_count": types.Int64Value(n.VMCount),
		}))
		names = append(names, types.StringValue(n.Name))
	}
	m := nodesDSModel{
		ID:    types.StringValue("nodes"),
		Nodes: types.ListValueMust(types.ObjectType{AttrTypes: nodeAttrTypes}, objs),
		Names: types.ListValueMust(types.StringType, names),
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, &m)...)
}
