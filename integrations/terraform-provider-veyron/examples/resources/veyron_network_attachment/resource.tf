resource "veyron_network_attachment" "lab" {
  name = "lab-net"
  cidr = "10.77.0.0/24" # used only when `config` is omitted

  deletion_protection = false
}
