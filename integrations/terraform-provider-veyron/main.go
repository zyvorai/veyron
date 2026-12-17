// Terraform provider for Veyron. Tested against a fake API, not verified against
// a live Veyron.
package main

import (
	"context"
	"flag"
	"log"

	"github.com/hashicorp/terraform-plugin-framework/providerserver"

	"github.com/zyvorai/veyron/integrations/terraform-provider-veyron/internal/provider"
)

var version = "dev"

func main() {
	var debug bool
	flag.BoolVar(&debug, "debug", false, "run the provider with support for debuggers")
	flag.Parse()

	err := providerserver.Serve(context.Background(), provider.New(version), providerserver.ServeOpts{
		Address: "registry.terraform.io/zyvorai/veyron",
		Debug:   debug,
	})
	if err != nil {
		log.Fatal(err)
	}
}
