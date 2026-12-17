data "veyron_nodes" "all" {}

output "node_names" {
  value = data.veyron_nodes.all.names
}
