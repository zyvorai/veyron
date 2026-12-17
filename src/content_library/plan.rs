// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Applying a cluster blueprint: a plan with a hash, and the apply that only runs for that exact plan.
//!
//! Applying is a dry run unless the caller sends `dry_run: false` together with the plan hash of a plan
//! they have seen and the blueprint name as a typed confirmation. The plan is built again on the server
//! when the apply arrives; if it no longer hashes to the same value (a blueprint, template or profile
//! changed meanwhile) nothing is created. VMs are created in dependency order; a VM whose dependency was
//! not created is skipped. Nothing is rolled back automatically: VMs that were created stay, and the answer
//! says which (name and UID). An explicit, confirmed rollback of a failed apply is in [`super::applies`].

use serde::{Deserialize, Serialize};

use crate::blueprints::Blueprint;
use crate::config::VMConfig;
use crate::handlers::profiles::{DeployStep, build_deploy_plan};
use crate::profiles::Profile;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PlanStep {
    pub vm: String,
    pub spec: String,
    pub template: String,
    pub profile: Option<String>,
    pub cpus: u32,
    pub memory: String,
    pub disk: String,
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Plan {
    pub blueprint: String,
    pub namespace: String,
    pub prefix: String,
    pub start: bool,
    pub steps: Vec<PlanStep>,
    pub hash: String,
}

/// Resolve the blueprint into creatable VMs (every unknown template, profile or dependency is reported
/// together) and hash the result.
pub(crate) fn build(
    bp: &Blueprint,
    prefix: &str,
    namespace: &str,
    start: bool,
    template: impl Fn(&str) -> Option<VMConfig>,
    profile: impl Fn(&str) -> Option<Profile>,
) -> anyhow::Result<(Plan, Vec<DeployStep>)> {
    let deploy = build_deploy_plan(bp, prefix, namespace, start, template, profile)?;
    let steps: Vec<PlanStep> = deploy
        .iter()
        .map(|d| PlanStep {
            vm: d.config.name.clone(),
            spec: d.spec.name.clone(),
            template: d.spec.template.clone(),
            profile: d.spec.profile.clone(),
            cpus: d.config.cpu.cores,
            memory: d.config.memory.size.clone(),
            disk: d.config.default_disk_size_label(),
            depends_on: d.spec.depends_on.clone(),
        })
        .collect();
    let mut plan = Plan {
        blueprint: bp.name.clone(),
        namespace: namespace.to_string(),
        prefix: prefix.to_string(),
        start,
        steps,
        hash: String::new(),
    };
    let body = serde_json::to_string(&plan)?;
    plan.hash = super::sha256_hex(body.as_bytes());
    Ok((plan, deploy))
}

/// The answer of a blueprint validation: the same checks as an apply's dry run, with no side effects.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Validation {
    pub valid: bool,
    pub problems: Vec<String>,
    pub plan: Option<Plan>,
}

/// Check a blueprint definition (structure, dependencies, every template and profile it names) and, when it
/// is sound, return the plan an apply into `namespace` would build. Creates nothing.
pub(crate) fn validate(
    bp: &Blueprint,
    namespace: &str,
    custom_profiles: &[Profile],
    custom_templates: &[super::templates::CustomTemplate],
) -> Validation {
    let invalid = |problems: Vec<String>| Validation {
        valid: false,
        problems,
        plan: None,
    };
    if let Err(e) = crate::blueprints::validate_blueprint(bp) {
        return invalid(vec![e.to_string()]);
    }
    let builtin = crate::profiles::builtin_list();
    match build(
        bp,
        &bp.name,
        namespace,
        false,
        |t| super::templates::resolve(t, custom_templates),
        |n| {
            custom_profiles
                .iter()
                .chain(builtin.iter())
                .find(|p| p.name == n)
                .cloned()
        },
    ) {
        Ok((plan, _)) => Validation {
            valid: true,
            problems: vec![],
            plan: Some(plan),
        },
        Err(e) => invalid(
            e.to_string()
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect(),
        ),
    }
}

#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
pub struct Outcome {
    pub created: Vec<String>,
    /// The same machines with the UID each got, for the apply record (what a rollback may delete).
    pub created_machines: Vec<super::applies::CreatedVm>,
    pub failed: Vec<Failure>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Failure {
    pub vm: String,
    pub reason: String,
}

#[allow(async_fn_in_trait)]
pub trait VmCreator {
    /// Create the machine; return its UID (empty when it was created but could not be read back).
    /// Creating over an existing machine of the same name must fail, never replace it.
    async fn create(&self, config: &VMConfig) -> Result<String, String>;
}

/// Create the planned VMs in order. Stops creating nothing: independent VMs are still tried after a
/// failure, only dependents of a failed VM are skipped.
pub(crate) async fn apply<C: VmCreator>(
    steps: &[DeployStep],
    creator: &C,
    apply_id: &str,
) -> Outcome {
    let mut out = Outcome::default();
    let mut bad: std::collections::HashSet<String> = std::collections::HashSet::new();
    for s in steps {
        let vm = s.config.name.clone();
        if let Some(dep) = s.spec.depends_on.iter().find(|d| bad.contains(*d)) {
            bad.insert(s.spec.name.clone());
            out.failed.push(Failure {
                vm,
                reason: format!("skipped: dependency '{dep}' was not created"),
            });
            continue;
        }
        // Stamp the apply on the machine so a later rollback can tell it from any other machine.
        let mut config = s.config.clone();
        config.labels.insert(
            super::applies::LABEL_APPLY.to_string(),
            apply_id.to_string(),
        );
        match creator.create(&config).await {
            Ok(uid) => {
                out.created_machines.push(super::applies::CreatedVm {
                    name: vm.clone(),
                    uid,
                });
                out.created.push(vm);
            }
            Err(e) => {
                bad.insert(s.spec.name.clone());
                out.failed.push(Failure { vm, reason: e });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blueprints::VMSpec;
    use crate::config::VMConfigBuilder;
    use std::collections::HashMap;
    use std::sync::Mutex;

    fn spec(name: &str, deps: &[&str]) -> VMSpec {
        VMSpec {
            name: name.into(),
            template: "t".into(),
            profile: None,
            cpu: None,
            memory: None,
            disk_size: None,
            depends_on: deps.iter().map(|s| s.to_string()).collect(),
            labels: HashMap::new(),
        }
    }

    fn blueprint() -> Blueprint {
        Blueprint {
            name: "stack".into(),
            description: "d".into(),
            vms: vec![spec("web", &["db"]), spec("db", &[])],
            tags: vec![],
        }
    }

    fn tmpl(_: &str) -> Option<VMConfig> {
        Some(VMConfigBuilder::new("t").memory("1Gi").build())
    }
    fn no_profile(_: &str) -> Option<Profile> {
        None
    }

    #[test]
    fn the_plan_is_ordered_and_its_hash_follows_every_input() {
        let (p, _) = build(&blueprint(), "x", "dev", false, tmpl, no_profile).unwrap();
        assert_eq!(
            p.steps.iter().map(|s| s.vm.as_str()).collect::<Vec<_>>(),
            ["x-db", "x-web"]
        );
        assert_eq!(p.hash.len(), 64);
        let (again, _) = build(&blueprint(), "x", "dev", false, tmpl, no_profile).unwrap();
        assert_eq!(p.hash, again.hash);
        for other in [
            build(&blueprint(), "y", "dev", false, tmpl, no_profile)
                .unwrap()
                .0,
            build(&blueprint(), "x", "prod", false, tmpl, no_profile)
                .unwrap()
                .0,
            build(&blueprint(), "x", "dev", true, tmpl, no_profile)
                .unwrap()
                .0,
        ] {
            assert_ne!(p.hash, other.hash);
        }
        let mut changed = blueprint();
        changed.vms[0].memory = Some("8Gi".into());
        assert_ne!(
            p.hash,
            build(&changed, "x", "dev", false, tmpl, no_profile)
                .unwrap()
                .0
                .hash
        );
    }

    #[test]
    fn validation_reports_every_problem_and_creates_nothing() {
        let mut bad = blueprint();
        bad.vms[0].template = "no-such-template-xyz".into();
        let v = validate(&bad, "dev", &[], &[]);
        assert!(!v.valid && v.plan.is_none());
        assert!(
            v.problems.iter().any(|p| p.contains("template not found")),
            "{:?}",
            v.problems
        );
        let mut cyc = blueprint();
        cyc.vms[1].depends_on = vec!["web".into()];
        assert!(!validate(&cyc, "dev", &[], &[]).valid);
    }

    #[test]
    fn a_blueprint_with_a_missing_template_has_no_plan() {
        let e = build(&blueprint(), "x", "dev", false, |_| None, no_profile)
            .err()
            .unwrap();
        assert!(e.to_string().contains("template not found"), "{e}");
    }

    struct Fake {
        fail: &'static str,
        seen: Mutex<Vec<String>>,
    }
    impl VmCreator for Fake {
        async fn create(&self, c: &VMConfig) -> Result<String, String> {
            self.seen.lock().unwrap().push(c.name.clone());
            if c.name == self.fail {
                Err("quota exceeded".into())
            } else {
                Ok(format!("uid-{}", c.name))
            }
        }
    }

    #[tokio::test]
    async fn dependents_of_a_failed_vm_are_skipped_not_created() {
        let (_, steps) = build(&blueprint(), "x", "dev", false, tmpl, no_profile).unwrap();
        let f = Fake {
            fail: "x-db",
            seen: Mutex::new(vec![]),
        };
        let out = apply(&steps, &f, "apl-test").await;
        assert!(out.created.is_empty());
        assert_eq!(out.failed.len(), 2);
        assert!(
            out.failed[1]
                .reason
                .contains("dependency 'db' was not created")
        );
        assert_eq!(*f.seen.lock().unwrap(), vec!["x-db".to_string()]);
        let f = Fake {
            fail: "none",
            seen: Mutex::new(vec![]),
        };
        let out = apply(&steps, &f, "apl-test").await;
        assert_eq!(out.created, vec!["x-db", "x-web"]);
        assert_eq!(out.created_machines[0].uid, "uid-x-db");
    }
}
