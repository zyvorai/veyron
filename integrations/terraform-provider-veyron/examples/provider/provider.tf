terraform {
  required_providers {
    veyron = {
      source = "zyvorai/veyron"
    }
  }
}

# Credentials come from VEYRON_URL and VEYRON_TOKEN; keep the token out of HCL and state files.
provider "veyron" {
  # url               = "https://veyron.example.com"
  # ca_bundle         = "/etc/ssl/veyron-ca.pem"
  default_namespace = "nc-lab"
}
