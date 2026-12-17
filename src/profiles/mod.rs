// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// VM Profiles System - Pre-configured resource profiles for different workloads
// This is an innovative feature that makes VM creation easier and optimized

mod builtin;
mod storage;
mod validator;

pub use validator::{validate_name, validate_profile};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::RwLock;

use crate::config::VMConfig;

pub static PROFILES: LazyLock<RwLock<ProfileManager>> =
    LazyLock::new(|| match ProfileManager::new() {
        Ok(manager) => RwLock::new(manager),
        Err(e) => {
            log::error!(
                "Failed to initialize ProfileManager: {}. Using empty manager.",
                e
            );
            RwLock::new(ProfileManager::empty())
        }
    });

/// The built-in profiles, sorted by name (the cluster-side store adds its own on top).
pub fn builtin_list() -> Vec<Profile> {
    let mut v: Vec<Profile> = builtin::builtin_profiles().into_values().collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

/// Profile represents a pre-configured resource allocation template
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    pub description: String,
    pub cpu_cores: u32,
    pub cpu_sockets: u32,
    pub cpu_threads: u32,
    pub memory: String,
    pub disk_size: String,
    pub use_cases: Vec<String>,
    pub recommended_os: Vec<String>,
}

/// ProfileManager manages all available profiles (builtin and custom)
pub struct ProfileManager {
    builtin_profiles: HashMap<String, Profile>,
    custom_profiles: HashMap<String, Profile>,
    storage: storage::ProfileStorage,
}

impl ProfileManager {
    pub fn new() -> Result<Self> {
        let builtin_profiles = builtin::builtin_profiles();
        let storage = storage::ProfileStorage::new()?;
        let custom_profiles = storage.load_all()?;

        Ok(Self {
            builtin_profiles,
            custom_profiles,
            storage,
        })
    }

    /// Create an empty manager (fallback when initialization fails)
    fn empty() -> Self {
        Self {
            builtin_profiles: builtin::builtin_profiles(),
            custom_profiles: HashMap::new(),
            storage: storage::ProfileStorage::in_memory(),
        }
    }

    /// Get a profile by name (checks custom first, then builtin)
    pub fn get(&self, name: &str) -> Option<Profile> {
        self.custom_profiles
            .get(name)
            .or_else(|| self.builtin_profiles.get(name))
            .cloned()
    }

    /// List all profiles (builtin + custom)
    pub fn list(&self) -> Vec<Profile> {
        let mut profiles: Vec<_> = self
            .builtin_profiles
            .values()
            .chain(self.custom_profiles.values())
            .cloned()
            .collect();

        profiles.sort_by(|a, b| a.name.cmp(&b.name));
        profiles
    }

    /// Check if a profile exists
    pub fn exists(&self, name: &str) -> bool {
        self.custom_profiles.contains_key(name) || self.builtin_profiles.contains_key(name)
    }

    /// Check if a profile is builtin
    pub fn is_builtin(&self, name: &str) -> bool {
        self.builtin_profiles.contains_key(name)
    }

    /// Create a custom profile
    pub fn create_custom(&mut self, profile: Profile) -> Result<()> {
        // Validate the profile
        validator::validate_profile(&profile)?;

        // Check if profile already exists
        if self.exists(&profile.name) {
            anyhow::bail!("Profile '{}' already exists", profile.name);
        }

        // Save to disk
        self.storage.save(&profile)?;

        // Add to in-memory map
        self.custom_profiles.insert(profile.name.clone(), profile);

        Ok(())
    }

    /// Update a custom profile
    pub fn update_custom(&mut self, profile: Profile) -> Result<()> {
        // Validate the profile
        validator::validate_profile(&profile)?;

        // Check if it's a builtin profile
        if self.is_builtin(&profile.name) {
            anyhow::bail!("Cannot modify builtin profile '{}'", profile.name);
        }

        // Check if profile exists
        if !self.custom_profiles.contains_key(&profile.name) {
            anyhow::bail!("Custom profile '{}' not found", profile.name);
        }

        // Save to disk
        self.storage.save(&profile)?;

        // Update in-memory map
        self.custom_profiles.insert(profile.name.clone(), profile);

        Ok(())
    }

    /// Delete a custom profile
    pub fn delete_custom(&mut self, name: &str) -> Result<()> {
        // Check if it's a builtin profile
        if self.is_builtin(name) {
            anyhow::bail!("Cannot delete builtin profile '{}'", name);
        }

        // Check if profile exists
        if !self.custom_profiles.contains_key(name) {
            anyhow::bail!("Custom profile '{}' not found", name);
        }

        // Delete from disk
        self.storage.delete(name)?;

        // Remove from in-memory map
        self.custom_profiles.remove(name);

        Ok(())
    }

    /// Get profile recommendation based on use case keywords
    pub fn recommend(&self, use_case: &str) -> Vec<Profile> {
        let use_case_lower = use_case.to_lowercase();
        let mut matches: Vec<_> = self
            .list()
            .into_iter()
            .filter(|p| {
                p.use_cases.iter().any(|uc| {
                    uc.to_lowercase().contains(&use_case_lower)
                        || use_case_lower.contains(&uc.to_lowercase())
                })
            })
            .collect();

        matches.sort_by(|a, b| a.name.cmp(&b.name));
        matches
    }

    /// Reload custom profiles from disk
    pub fn reload(&mut self) -> Result<()> {
        self.custom_profiles = self.storage.load_all()?;
        Ok(())
    }

    /// Profiles built for one kind of workload. They list OS names they suit, but they must not be
    /// picked just because a template name matches: the generic match below takes the first profile
    /// in alphabetical order, which used to give a plain `debian-12`, `ubuntu-22.04`, `almalinux`
    /// or `rocky` VM the `database` size (6 CPU, 16Gi, 200Gi disk). They are chosen by name
    /// (`--profile`, a `postgres` or `database` template) or by a blueprint, never by the generic match.
    const SPECIALIST_PROFILES: &[&str] = &["database", "high-perf"];

    /// Suggest a resource profile name for a VM template (rule-based, not ML).
    pub fn suggest_profile_for_template(template_name: &str) -> Option<String> {
        let t = template_name.to_lowercase();
        if t.starts_with("windows") {
            return Some("prod".to_string());
        }
        if t.contains("alpine") || t.contains("talos") || t.contains("flatcar") {
            return Some("minimal".to_string());
        }
        if t.contains("database") || t.contains("postgres") {
            return Some("database".to_string());
        }
        if let Ok(profiles) = PROFILES.read() {
            for p in profiles.list() {
                if Self::SPECIALIST_PROFILES.contains(&p.name.as_str()) {
                    continue;
                }
                if p.recommended_os.iter().any(|os| {
                    let os_l = os.to_lowercase();
                    t == os_l || t.starts_with(&format!("{os_l}-"))
                }) {
                    return Some(p.name.clone());
                }
            }
        }
        Some("dev".to_string())
    }

    /// Apply the suggested profile's CPU, memory and root disk size to a VMConfig, replacing the
    /// template's own sizing. Returns the profile name and a one-line summary of the sizing it set,
    /// so the caller can tell the user: the template alone shows different numbers.
    pub fn apply_suggested_profile(
        config: &mut VMConfig,
        template_name: &str,
    ) -> Option<(String, String)> {
        let profile_name = Self::suggest_profile_for_template(template_name)?;
        let profiles = PROFILES.read().ok()?;
        let profile = profiles.get(&profile_name)?;
        config.cpu.cores = profile.cpu_cores;
        config.cpu.sockets = profile.cpu_sockets;
        config.cpu.threads = profile.cpu_threads;
        config.memory.size = profile.memory.clone();
        if let Some(disk) = config.disks.first_mut() {
            disk.size = profile.disk_size.clone();
        }
        let summary = format!(
            "{} CPU, {} memory, {} disk",
            profile.cpu_cores * profile.cpu_sockets.max(1) * profile.cpu_threads.max(1),
            profile.memory,
            profile.disk_size
        );
        Some((profile_name, summary))
    }
}

impl Default for ProfileManager {
    fn default() -> Self {
        Self::new().unwrap_or_else(|e| {
            log::error!(
                "Failed to initialize ProfileManager: {}. Using empty manager.",
                e
            );
            Self::empty()
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_dev_profile_uses_the_console_and_api_default_root_disk() {
        let pm = ProfileManager::new().unwrap();
        assert_eq!(
            pm.get("dev").unwrap().disk_size,
            crate::kairon::converter::DEFAULT_ROOT_DISK_SIZE
        );
        let mut cfg = crate::config::VMConfigBuilder::new("n")
            .add_blank_disk("rootdisk", "1Gi", 1)
            .build();
        ProfileManager::apply_suggested_profile(&mut cfg, "ubuntu-24.04").unwrap();
        assert_eq!(cfg.disks[0].size, "20Gi");
    }

    #[test]
    fn generic_template_match_never_picks_a_specialist_profile() {
        for t in [
            "debian-12",
            "ubuntu-22.04",
            "ubuntu-24.04",
            "almalinux-9",
            "rocky-9",
            "fedora-44",
        ] {
            let p = ProfileManager::suggest_profile_for_template(t).unwrap();
            assert!(
                !ProfileManager::SPECIALIST_PROFILES.contains(&p.as_str()),
                "{t} was given the specialist profile {p}"
            );
        }
    }

    #[test]
    fn named_workloads_still_get_their_profile() {
        assert_eq!(
            ProfileManager::suggest_profile_for_template("postgres-16").as_deref(),
            Some("database")
        );
        assert_eq!(
            ProfileManager::suggest_profile_for_template("windows-2022").as_deref(),
            Some("prod")
        );
        assert_eq!(
            ProfileManager::suggest_profile_for_template("alpine").as_deref(),
            Some("minimal")
        );
    }

    use super::*;

    #[test]
    fn test_profile_manager() {
        let manager = ProfileManager::new().unwrap();

        assert!(manager.exists("dev"));
        assert!(manager.exists("prod"));
        assert!(manager.exists("high-perf"));
        assert!(!manager.exists("nonexistent"));

        let dev = manager.get("dev").unwrap();
        assert_eq!(dev.cpu_cores, 1);
        assert_eq!(dev.memory, "2Gi");
    }

    #[test]
    fn test_list_profiles() {
        let manager = ProfileManager::new().unwrap();
        let profiles = manager.list();

        assert!(profiles.len() >= 8);
    }

    #[test]
    fn test_recommend() {
        let manager = ProfileManager::new().unwrap();

        let db_profiles = manager.recommend("database");
        assert!(!db_profiles.is_empty());
        assert!(db_profiles.iter().any(|p| p.name == "database"));

        let web_profiles = manager.recommend("web");
        assert!(!web_profiles.is_empty());
        assert!(web_profiles.iter().any(|p| p.name == "web"));
    }

    #[test]
    fn test_builtin_check() {
        let manager = ProfileManager::new().unwrap();

        assert!(manager.is_builtin("dev"));
        assert!(manager.is_builtin("prod"));
        assert!(!manager.is_builtin("nonexistent"));
    }

    #[test]
    fn test_suggest_profile_for_template() {
        assert_eq!(
            ProfileManager::suggest_profile_for_template("ubuntu"),
            Some("dev".to_string())
        );
        assert_eq!(
            ProfileManager::suggest_profile_for_template("windows-11"),
            Some("prod".to_string())
        );
        assert_eq!(
            ProfileManager::suggest_profile_for_template("alpine"),
            Some("minimal".to_string())
        );
    }

    #[test]
    fn test_create_custom() {
        let mut manager = ProfileManager::new().unwrap();

        let custom = Profile {
            name: "custom-test".to_string(),
            description: "Custom test profile".to_string(),
            cpu_cores: 4,
            cpu_sockets: 1,
            cpu_threads: 1,
            memory: "8Gi".to_string(),
            disk_size: "40Gi".to_string(),
            use_cases: vec![],
            recommended_os: vec![],
        };

        // Should succeed (may fail if profile already exists from previous test run)
        let result = manager.create_custom(custom.clone());
        if result.is_err() {
            // Clean up and retry
            let _ = manager.delete_custom("custom-test");
            manager.create_custom(custom.clone()).unwrap();
        }

        // Should exist now
        assert!(manager.exists("custom-test"));
        assert!(!manager.is_builtin("custom-test"));

        // Creating again should fail
        assert!(manager.create_custom(custom).is_err());

        // Clean up
        let _ = manager.delete_custom("custom-test");
    }
}
