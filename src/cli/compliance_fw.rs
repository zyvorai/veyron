// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron compliance-*`: PCI DSS, HIPAA and SOC 2 technical-controls checks.

use clap::Subcommand;

const COMPLIANCE_HELP: &str = "\
A technical-controls check of what Veyron can read from the cluster. It is not an audit, an
assessment or a certification. Controls Veyron cannot check are listed as manual with guidance and
are never passed. The score counts automated controls only. Frameworks: pci-dss, hipaa, soc2.

Results are stored in the cluster (ConfigMaps in --namespace, which must be the namespace veyron-api
runs in, usually veyron-system); the newest 20 runs per framework are kept.

EXAMPLES:
  veyron --namespace veyron-system compliance-run --framework pci-dss
  veyron --namespace veyron-system compliance-report --framework pci-dss --format csv > pci.csv
  veyron --namespace veyron-system compliance-report --framework soc2 --history
  veyron --namespace veyron-system compliance-waive --framework soc2 --control CC6.6 \\
      --reason 'Egress filtered at the perimeter firewall' --approver ciso@example.com --expires 2027-03-01 --apply";

#[derive(Subcommand, Debug, Clone)]
pub enum ComplianceFwCommands {
    /// List the controls of a framework: which are automated and which are manual
    #[command(after_help = COMPLIANCE_HELP)]
    ComplianceFrameworks {
        /// Framework (pci-dss, hipaa, soc2); omit to list the frameworks
        #[arg(short, long)]
        framework: Option<String>,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },

    /// Run a framework check now against the cluster and store the result
    #[command(after_help = COMPLIANCE_HELP)]
    ComplianceRun {
        /// Framework (pci-dss, hipaa, soc2)
        #[arg(short, long)]
        framework: String,
        /// Output format (csv is one row per control)
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json", "csv"])]
        output: String,
        /// Exit non-zero when an automated control fails and is not waived
        #[arg(long)]
        exit_code: bool,
    },

    /// Show a stored run (the newest of a framework, or --run-id), or the run history
    #[command(after_help = COMPLIANCE_HELP)]
    ComplianceReport {
        /// Framework (pci-dss, hipaa, soc2); not needed with --run-id
        #[arg(short, long)]
        framework: Option<String>,
        /// A stored run id, as listed by --history
        #[arg(short, long)]
        run_id: Option<String>,
        /// List the stored runs instead of showing one
        #[arg(long)]
        history: bool,
        /// Output format (csv is one row per control)
        #[arg(long = "format", short = 'o', default_value = "table", value_parser = ["table", "yaml", "json", "csv"])]
        format: String,
    },

    /// List, record or revoke waivers (an accepted failing control, with reason, approver and expiry)
    #[command(after_help = COMPLIANCE_HELP)]
    ComplianceWaive {
        /// Framework (pci-dss, hipaa, soc2)
        #[arg(short, long)]
        framework: Option<String>,
        /// Control id, such as 1.3.2 or CC6.6 (an automated control)
        #[arg(short, long)]
        control: Option<String>,
        /// Why the failure is accepted (at least 10 characters)
        #[arg(long)]
        reason: Option<String>,
        /// Who approved it
        #[arg(long)]
        approver: Option<String>,
        /// When it ends: a date (2027-03-01) or an RFC 3339 time; at most 365 days away
        #[arg(long)]
        expires: Option<String>,
        /// Revoke the waiver with this id
        #[arg(long)]
        revoke: Option<String>,
        /// List waivers instead of recording one
        #[arg(long)]
        list: bool,
        /// Really record or revoke it (without this the command only shows what it would do)
        #[arg(long)]
        apply: bool,
        /// Output format
        #[arg(short, long, default_value = "table", value_parser = ["table", "yaml", "json"])]
        output: String,
    },
}
