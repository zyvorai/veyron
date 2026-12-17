// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `veyron content-*`, `git-source-*` and `blueprint-import-local`: the content library (signed bundles
//! imported as drafts), git template sources, and moving old local blueprints to the cluster.

use clap::Subcommand;

const HELP: &str = "\
Bundles are JSON files (format veyron-content-bundle/v1) with a manifest, a detached ed25519 signature
and the files. Import stores DRAFTS only; nothing is applied. Unsigned bundles and bundles signed by a
key that is not trusted are refused unless --allow-unsigned is given with --confirm <bundle name>.
State lives in the cluster (ConfigMaps in --namespace, the namespace veyron-api runs in).
Tested with fakes, not verified on a live cluster.

EXAMPLES:
  veyron --namespace veyron-system content-key-add --public-key <base64> --label Zyvor
  veyron --namespace veyron-system content-verify pack.json
  veyron --namespace veyron-system content-import pack.json
  veyron --namespace veyron-system git-source-add acme --url https://git.example.org/acme/templates.git
  veyron --namespace veyron-system git-source-sync acme --dry-run";

#[derive(Subcommand, Debug, Clone)]
pub enum ContentCommands {
    /// List the trusted signing keys
    #[command(after_help = HELP)]
    ContentKeys {
        #[arg(short, long, default_value = "table", value_parser = ["table", "json"])]
        output: String,
    },
    /// Trust an ed25519 public key (base64, 32 bytes)
    ContentKeyAdd {
        #[arg(long)]
        public_key: String,
        #[arg(long)]
        label: String,
    },
    /// Stop trusting a key (drafts already imported stay)
    ContentKeyRemove { id: String },
    /// Check a bundle file and show its trust level; stores nothing
    ContentVerify { file: String },
    /// Verify a bundle file and store its files as drafts
    ContentImport {
        file: String,
        /// Import although the bundle is unsigned or its key is not trusted
        #[arg(long)]
        allow_unsigned: bool,
        /// With --allow-unsigned: the bundle's name, typed
        #[arg(long)]
        confirm: Option<String>,
    },
    /// List drafts
    ContentDrafts {
        #[arg(short, long, default_value = "table", value_parser = ["table", "json"])]
        output: String,
    },
    /// Delete a draft
    ContentDraftDelete { id: String },
    /// Turn a blueprint draft into a cluster blueprint (template drafts answer "not implemented")
    ContentDraftPromote { id: String },
    /// List git template sources
    GitSourceList {
        #[arg(short, long, default_value = "table", value_parser = ["table", "json"])]
        output: String,
    },
    /// Add a git source (https only, no credentials in the URL)
    GitSourceAdd {
        name: String,
        #[arg(long)]
        url: String,
        /// Branch, tag or commit SHA
        #[arg(long = "ref")]
        reference: Option<String>,
        /// Allow loopback, link-local and private addresses (needs --confirm <name>)
        #[arg(long)]
        allow_private: bool,
        #[arg(long)]
        confirm: Option<String>,
    },
    /// Remove a git source
    GitSourceRemove { name: String },
    /// Pull templates/ and blueprints/ at the pinned commit and store them as unsigned drafts
    GitSourceSync {
        name: String,
        /// Move the pin to where the ref points now
        #[arg(long)]
        repin: bool,
        /// Fetch and check only
        #[arg(long)]
        dry_run: bool,
    },
    /// Upload blueprints from the old local files (<config dir>/veyron/blueprints) to the cluster
    BlueprintImportLocal,
    /// Upload profiles from the old local files (<config dir>/veyron/profiles) to the cluster
    ProfileImportLocal,
    /// Build an UNSIGNED bundle of cluster blueprints and profiles (sign it with bundle-sign)
    ContentExport {
        /// Bundle name (lowercase letters, digits, -)
        name: String,
        #[arg(long)]
        version: String,
        #[arg(long)]
        publisher: Option<String>,
        /// A cluster blueprint to include (repeatable)
        #[arg(long = "blueprint")]
        blueprints: Vec<String>,
        /// A cluster profile to include (repeatable)
        #[arg(long = "profile")]
        profiles: Vec<String>,
        /// Write the bundle here (refuses to overwrite); default is stdout
        #[arg(long)]
        out: Option<String>,
    },
    /// Make a new ed25519 signing key: the private key goes to a file (mode 0600, never overwritten) and only the public key is printed
    BundleKeygen {
        /// Where to write the private key file
        #[arg(long)]
        out: String,
    },
    /// Sign a bundle's manifest with a private key file; the key never leaves this machine
    BundleSign {
        /// The bundle file (from content-export)
        file: String,
        /// The private key file made by bundle-keygen
        #[arg(long)]
        key: String,
        /// Write the signed bundle here (refuses to overwrite); default is stdout
        #[arg(long)]
        out: Option<String>,
    },
}
