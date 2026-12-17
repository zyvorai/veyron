terraform {
  required_providers {
    veyron = { source = "zyvorai/veyron" }
  }
}

provider "veyron" {
  default_namespace = "nc-lab"
}

resource "veyron_network_attachment" "lab" {
  name                = "lab-net"
  cidr                = "10.77.0.0/24"
  deletion_protection = false
}

resource "veyron_machine" "web" {
  count               = 2
  name                = "web-${count.index}"
  instance_type       = "u1.small"
  deletion_protection = false
}

data "veyron_nodes" "all" {}

output "nodes" { value = data.veyron_nodes.all.names }
output "machines" { value = [for m in veyron_machine.web : "${m.name}=${m.status}"] }
