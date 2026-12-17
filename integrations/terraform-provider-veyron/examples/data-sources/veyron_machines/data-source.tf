data "veyron_machines" "running_web" {
  namespace   = "nc-lab"
  name_prefix = "web"
  status      = "Running"
}
