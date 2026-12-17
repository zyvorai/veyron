resource "veyron_machine" "web" {
  name          = "web-1"
  instance_type = "u1.large"
  disk_size     = "40Gi"

  # Hot-plugged in place on change; the API decides whether it applies live.
  cpus   = 2
  memory = "4Gi"

  # Block until the API reports Running and ready (default). The guest boots
  # asynchronously, so without this the status is only what the API said right
  # after accepting the request.
  wait_for_ready = true
  wait_timeout   = "10m"

  # Destroy is refused while true: Veyron's DELETE has no server-side dry run.
  deletion_protection = false
}

output "web_status" {
  value = veyron_machine.web.status
}
