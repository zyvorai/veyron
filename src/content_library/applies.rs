// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Apply records and the explicit rollback of a partly failed blueprint apply.
//!
//! Every real apply writes a record (kept in the `veyron-blueprint-applies` ConfigMap, the last 20 per
//! blueprint) with the name and UID of every machine the apply created. Each machine is stamped with the
//! label `veyron.io/blueprint-apply=<apply id>` when it is created.
//!
//! There is no automatic rollback. After a failed apply the caller may ask for one, as a follow-up:
//! a dry run lists exactly what would be deleted and carries a plan hash; a real run needs that hash and the
//! typed phrase `rollback <apply id>`. A machine is deleted only when the live machine of that name still has
//! the recorded UID AND carries this apply's label (the delete itself carries a UID precondition). A machine
//! that existed before the apply is never in the record, so it is never touched, even if it has the same
//! name as one the apply tried to create (that create fails and is not recorded as created).
//!
//! Tested with fakes, not verified on a live cluster.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::plan::Failure;
use super::sha256_hex;
use super::store::{MAX_BYTES, StoreError};
use crate::compliance_fw::store::Backend;

pub const CM: &str = "veyron-blueprint-applies";
pub const LABEL_APPLY: &str = "veyron.io/blueprint-apply";
pub const MAX_PER_BLUEPRINT: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedVm {
    pub name: String,
    /// The machine's UID at creation; empty when it could not be read back (such a machine is never rolled back).
    pub uid: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    pub vm: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RollbackRecord {
    pub at: String,
    pub actor: String,
    pub deleted: Vec<String>,
    pub skipped: Vec<Skipped>,
    pub failed: Vec<Failure>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyRecord {
    pub id: String,
    pub blueprint: String,
    pub namespace: String,
    pub prefix: String,
    pub plan_hash: String,
    pub actor: String,
    pub at: String,
    pub created: Vec<CreatedVm>,
    pub failed: Vec<Failure>,
    #[serde(default)]
    pub rollback: Option<RollbackRecord>,
}

impl ApplyRecord {
    /// A rollback is offered only for an apply that failed, and only once.
    pub fn rollback_offered(&self) -> bool {
        !self.failed.is_empty() && !self.created.is_empty() && self.rollback.is_none()
    }
}

/// A fresh id; it is stamped on the machines before they are created.
pub fn new_id(blueprint: &str, plan_hash: &str, now: DateTime<Utc>) -> String {
    let seed = format!(
        "{blueprint}:{plan_hash}:{}",
        now.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
    );
    format!("apl-{}", &sha256_hex(seed.as_bytes())[..12])
}

pub fn confirm_phrase(id: &str) -> String {
    format!("rollback {id}")
}

fn key(blueprint: &str) -> String {
    format!("{blueprint}.json")
}

fn bad(m: impl Into<String>) -> StoreError {
    StoreError::BadRequest(m.into())
}

fn lock() -> &'static tokio::sync::Mutex<()> {
    static L: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    L.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// Newest first. A record that cannot be read is an error, never "no history".
pub async fn list<B: Backend>(b: &B, blueprint: &str) -> Result<Vec<ApplyRecord>, StoreError> {
    match b
        .get(CM, &key(blueprint))
        .await
        .map_err(StoreError::Cluster)?
    {
        None => Ok(vec![]),
        Some(t) => serde_json::from_str(&t)
            .map_err(|e| StoreError::Cluster(format!("stored apply records are unreadable: {e}"))),
    }
}

pub async fn get<B: Backend>(b: &B, blueprint: &str, id: &str) -> Result<ApplyRecord, StoreError> {
    list(b, blueprint)
        .await?
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| StoreError::NotFound(format!("no apply '{id}' of blueprint '{blueprint}'")))
}

async fn save<B: Backend>(
    b: &B,
    blueprint: &str,
    mut all: Vec<ApplyRecord>,
) -> Result<(), StoreError> {
    all.truncate(MAX_PER_BLUEPRINT);
    // Stay under the ConfigMap limit: the oldest records go first (the newest is always kept).
    let text = loop {
        let t = serde_json::to_string(&all).map_err(|e| StoreError::Cluster(e.to_string()))?;
        if t.len() <= MAX_BYTES || all.len() <= 1 {
            break t;
        }
        all.pop();
    };
    b.put(CM, "blueprint-applies", &key(blueprint), &text)
        .await
        .map_err(StoreError::Cluster)
}

/// Store a finished apply (newest first, at most 20 per blueprint).
pub async fn record<B: Backend>(b: &B, rec: ApplyRecord) -> Result<(), StoreError> {
    let _g = lock().lock().await;
    let mut all = list(b, &rec.blueprint).await?;
    all.insert(0, rec.clone());
    save(b, &rec.blueprint, all).await
}

/// What a rollback sees of a machine right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    pub uid: String,
    /// The value of the `veyron.io/blueprint-apply` label, if any.
    pub apply_label: Option<String>,
}

#[allow(async_fn_in_trait)]
pub trait MachineGate {
    /// The machine now, or None when there is none of that name.
    async fn inspect(&self, namespace: &str, name: &str) -> Result<Option<Live>, String>;
    /// Delete the machine only if it still has this UID.
    async fn delete(&self, namespace: &str, name: &str, uid: &str) -> Result<(), String>;
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RollbackPlan {
    pub apply_id: String,
    pub blueprint: String,
    pub namespace: String,
    pub will_delete: Vec<CreatedVm>,
    pub skipped: Vec<Skipped>,
    pub confirm_phrase: String,
    pub hash: String,
}

async fn verdict<G: MachineGate>(
    rec: &ApplyRecord,
    c: &CreatedVm,
    g: &G,
) -> Result<Result<(), String>, StoreError> {
    if c.uid.is_empty() {
        return Ok(Err(
            "the machine's UID was not recorded, so it cannot be verified; delete it by hand"
                .into(),
        ));
    }
    let live = g
        .inspect(&rec.namespace, &c.name)
        .await
        .map_err(StoreError::Cluster)?;
    Ok(match live {
        None => Err("no machine of that name exists any more".into()),
        Some(l) if l.uid != c.uid => Err(
            "a different machine with this name exists (its UID differs from the one the apply created); left alone"
                .into(),
        ),
        Some(l) if l.apply_label.as_deref() != Some(rec.id.as_str()) => Err(
            "the machine does not carry this apply's label; left alone".into(),
        ),
        Some(_) => Ok(()),
    })
}

/// What a rollback would delete now. Reads the cluster; changes nothing.
pub async fn plan_rollback<G: MachineGate>(
    rec: &ApplyRecord,
    g: &G,
) -> Result<RollbackPlan, StoreError> {
    if rec.rollback.is_some() {
        return Err(StoreError::Conflict(format!(
            "apply '{}' was already rolled back",
            rec.id
        )));
    }
    if rec.failed.is_empty() {
        return Err(StoreError::Conflict(format!(
            "apply '{}' did not fail; a rollback is offered only after a failed apply",
            rec.id
        )));
    }
    let mut will_delete = vec![];
    let mut skipped = vec![];
    for c in &rec.created {
        match verdict(rec, c, g).await? {
            Ok(()) => will_delete.push(c.clone()),
            Err(why) => skipped.push(Skipped {
                vm: c.name.clone(),
                reason: why,
            }),
        }
    }
    let body =
        serde_json::json!({ "apply": rec.id, "namespace": rec.namespace, "delete": will_delete });
    Ok(RollbackPlan {
        apply_id: rec.id.clone(),
        blueprint: rec.blueprint.clone(),
        namespace: rec.namespace.clone(),
        will_delete,
        skipped,
        confirm_phrase: confirm_phrase(&rec.id),
        hash: sha256_hex(body.to_string().as_bytes()),
    })
}

#[allow(clippy::too_many_arguments)]
/// Run a rollback: only for the hash of a plan the caller has seen and the typed phrase. Every machine is
/// verified again right before it is deleted.
pub async fn run_rollback<B: Backend, G: MachineGate>(
    b: &B,
    g: &G,
    blueprint: &str,
    id: &str,
    plan_hash: Option<&str>,
    confirm: Option<&str>,
    actor: &str,
    now: DateTime<Utc>,
) -> Result<(RollbackPlan, RollbackRecord), StoreError> {
    let _g = lock().lock().await;
    let mut all = list(b, blueprint).await?;
    let idx = all.iter().position(|r| r.id == id).ok_or_else(|| {
        StoreError::NotFound(format!("no apply '{id}' of blueprint '{blueprint}'"))
    })?;
    let rec = all[idx].clone();
    let plan = plan_rollback(&rec, g).await?;
    let deny = |why: String| async move {
        b.audit(
            actor,
            "blueprint.rollback",
            "denied",
            format!("{blueprint}/{id}: {why}"),
        )
        .await;
    };
    if plan_hash != Some(plan.hash.as_str()) {
        deny("plan hash missing or stale".into()).await;
        return Err(StoreError::Conflict(
            "plan_hash is missing or does not match the rollback plan the server builds now; run the dry run again and send its hash".into(),
        ));
    }
    if confirm != Some(plan.confirm_phrase.as_str()) {
        deny("confirmation missing".into()).await;
        return Err(bad(format!(
            "type '{}' in confirm to delete {} machine(s)",
            plan.confirm_phrase,
            plan.will_delete.len()
        )));
    }
    let mut out = RollbackRecord {
        at: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        actor: actor.to_string(),
        deleted: vec![],
        skipped: plan.skipped.clone(),
        failed: vec![],
    };
    for c in &plan.will_delete {
        // Verify once more, immediately before the delete.
        match verdict(&rec, c, g).await? {
            Err(why) => out.skipped.push(Skipped {
                vm: c.name.clone(),
                reason: why,
            }),
            Ok(()) => match g.delete(&rec.namespace, &c.name, &c.uid).await {
                Ok(()) => out.deleted.push(c.name.clone()),
                Err(e) => out.failed.push(Failure {
                    vm: c.name.clone(),
                    reason: e,
                }),
            },
        }
    }
    all[idx].rollback = Some(out.clone());
    save(b, blueprint, all).await?;
    b.audit(
        actor,
        "blueprint.rollback",
        if out.failed.is_empty() {
            "success"
        } else {
            "partial"
        },
        format!(
            "{blueprint}/{id} in {}: {} deleted, {} skipped, {} failed (plan {})",
            rec.namespace,
            out.deleted.len(),
            out.skipped.len(),
            out.failed.len(),
            &plan.hash[..12]
        ),
    )
    .await;
    Ok((plan, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blueprints::{Blueprint, VMSpec};
    use crate::config::VMConfigBuilder;
    use crate::content_library::plan::{self, VmCreator};
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Mem {
        cms: Mutex<HashMap<(String, String), String>>,
        events: Mutex<Vec<String>>,
    }
    impl Backend for Mem {
        async fn get(&self, n: &str, k: &str) -> Result<Option<String>, String> {
            Ok(self.cms.lock().unwrap().get(&(n.into(), k.into())).cloned())
        }
        async fn put(&self, n: &str, _l: &str, k: &str, v: &str) -> Result<(), String> {
            self.cms
                .lock()
                .unwrap()
                .insert((n.into(), k.into()), v.into());
            Ok(())
        }
        async fn audit(&self, a: &str, act: &str, o: &str, d: String) {
            self.events
                .lock()
                .unwrap()
                .push(format!("{a} {act} {o} {d}"));
        }
    }

    /// A fake cluster: machines by name with uid and labels. Creating over an existing name fails, like the
    /// real create does.
    type Machines = HashMap<String, (String, HashMap<String, String>)>;

    #[derive(Default)]
    struct Cluster {
        machines: Mutex<Machines>,
        fail_create: Vec<&'static str>,
        deleted: Mutex<Vec<String>>,
        next: Mutex<u32>,
    }
    impl Cluster {
        fn add(&self, name: &str, uid: &str, labels: &[(&str, &str)]) {
            self.machines.lock().unwrap().insert(
                name.into(),
                (
                    uid.into(),
                    labels
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .collect(),
                ),
            );
        }
    }
    impl VmCreator for Cluster {
        async fn create(&self, c: &crate::config::VMConfig) -> Result<String, String> {
            if self.fail_create.contains(&c.name.as_str()) {
                return Err("quota exceeded".into());
            }
            if self.machines.lock().unwrap().contains_key(&c.name) {
                return Err("already exists".into());
            }
            let mut n = self.next.lock().unwrap();
            *n += 1;
            let uid = format!("uid-new-{n}");
            self.machines
                .lock()
                .unwrap()
                .insert(c.name.clone(), (uid.clone(), c.labels.clone()));
            Ok(uid)
        }
    }
    impl MachineGate for Cluster {
        async fn inspect(&self, _ns: &str, name: &str) -> Result<Option<Live>, String> {
            Ok(self.machines.lock().unwrap().get(name).map(|(u, l)| Live {
                uid: u.clone(),
                apply_label: l.get(LABEL_APPLY).cloned(),
            }))
        }
        async fn delete(&self, _ns: &str, name: &str, uid: &str) -> Result<(), String> {
            let mut m = self.machines.lock().unwrap();
            match m.get(name) {
                Some((u, _)) if u == uid => {
                    m.remove(name);
                    self.deleted.lock().unwrap().push(name.into());
                    Ok(())
                }
                _ => Err("precondition failed".into()),
            }
        }
    }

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
            vms: vec![spec("a", &[]), spec("b", &[]), spec("c", &[])],
            tags: vec![],
        }
    }

    /// Apply the 3-VM blueprint into `cl` and store the record, like the API does.
    async fn do_apply(b: &Mem, cl: &Cluster) -> ApplyRecord {
        let tmpl = |_: &str| Some(VMConfigBuilder::new("t").memory("1Gi").build());
        let (p, steps) = plan::build(&blueprint(), "x", "dev", false, tmpl, |_| None).unwrap();
        let id = new_id("stack", &p.hash, Utc::now());
        let out = plan::apply(&steps, cl, &id).await;
        let rec = ApplyRecord {
            id,
            blueprint: "stack".into(),
            namespace: "dev".into(),
            prefix: "x".into(),
            plan_hash: p.hash,
            actor: "admin".into(),
            at: "t".into(),
            created: out.created_machines,
            failed: out.failed,
            rollback: None,
        };
        record(b, rec.clone()).await.unwrap();
        rec
    }

    #[tokio::test]
    async fn rollback_deletes_only_what_the_apply_created_and_never_a_pre_existing_machine() {
        let b = Mem::default();
        let cl = Cluster {
            fail_create: vec!["x-c"],
            ..Default::default()
        };
        // x-a existed before the apply, with the same name the apply wants.
        cl.add("x-a", "uid-old", &[("team", "ops")]);
        let rec = do_apply(&b, &cl).await;
        assert_eq!(
            rec.created
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            ["x-b"]
        );
        assert_eq!(rec.failed.len(), 2); // x-a already existed, x-c quota
        assert!(rec.rollback_offered());

        let plan = plan_rollback(&rec, &cl).await.unwrap();
        assert_eq!(plan.will_delete.len(), 1);
        assert_eq!(plan.will_delete[0].name, "x-b");
        assert!(
            cl.deleted.lock().unwrap().is_empty(),
            "dry run deletes nothing"
        );

        // Missing hash, wrong hash, missing phrase: nothing is deleted.
        for (h, c) in [
            (None, Some(plan.confirm_phrase.as_str())),
            (Some("0000"), Some(plan.confirm_phrase.as_str())),
            (Some(plan.hash.as_str()), None),
            (Some(plan.hash.as_str()), Some("rollback")),
        ] {
            let now = Utc::now();
            assert!(
                run_rollback(&b, &cl, "stack", &rec.id, h, c, "admin", now)
                    .await
                    .is_err()
            );
        }
        assert!(cl.deleted.lock().unwrap().is_empty());

        let (_, out) = run_rollback(
            &b,
            &cl,
            "stack",
            &rec.id,
            Some(&plan.hash),
            Some(&plan.confirm_phrase),
            "admin",
            Utc::now(),
        )
        .await
        .unwrap();
        assert_eq!(out.deleted, vec!["x-b"]);
        assert_eq!(*cl.deleted.lock().unwrap(), vec!["x-b".to_string()]);
        // The machine that existed before is untouched.
        assert!(cl.machines.lock().unwrap().contains_key("x-a"));
        // Only once.
        let again = plan_rollback(&get(&b, "stack", &rec.id).await.unwrap(), &cl).await;
        assert!(matches!(again, Err(StoreError::Conflict(_))));
        let ev = b.events.lock().unwrap().join("\n");
        assert!(ev.contains("blueprint.rollback denied"), "{ev}");
        assert!(ev.contains("blueprint.rollback success"), "{ev}");
    }

    #[tokio::test]
    async fn a_machine_whose_uid_or_label_differs_is_skipped() {
        let b = Mem::default();
        let cl = Cluster {
            fail_create: vec!["x-c"],
            ..Default::default()
        };
        let rec = do_apply(&b, &cl).await;
        assert_eq!(rec.created.len(), 2);
        // x-a was deleted and re-created by someone else (new uid, no label).
        cl.add("x-a", "uid-someone-else", &[]);
        // x-b keeps its uid but lost the apply label.
        cl.add("x-b", &rec.created[1].uid, &[("team", "ops")]);
        let plan = plan_rollback(&rec, &cl).await.unwrap();
        assert!(plan.will_delete.is_empty());
        assert_eq!(plan.skipped.len(), 2);
        assert!(plan.skipped[0].reason.contains("UID differs"));
        assert!(plan.skipped[1].reason.contains("label"));
        let (_, out) = run_rollback(
            &b,
            &cl,
            "stack",
            &rec.id,
            Some(&plan.hash),
            Some(&plan.confirm_phrase),
            "admin",
            Utc::now(),
        )
        .await
        .unwrap();
        assert!(out.deleted.is_empty());
        assert!(cl.deleted.lock().unwrap().is_empty());
        assert_eq!(cl.machines.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_machine_replaced_after_the_dry_run_is_skipped_by_the_real_run_or_the_hash_goes_stale()
     {
        let b = Mem::default();
        let cl = Cluster {
            fail_create: vec!["x-c"],
            ..Default::default()
        };
        let rec = do_apply(&b, &cl).await;
        let plan = plan_rollback(&rec, &cl).await.unwrap();
        assert_eq!(plan.will_delete.len(), 2);
        cl.add("x-a", "uid-replaced", &[]);
        let r = run_rollback(
            &b,
            &cl,
            "stack",
            &rec.id,
            Some(&plan.hash),
            Some(&plan.confirm_phrase),
            "admin",
            Utc::now(),
        )
        .await;
        assert!(matches!(r, Err(StoreError::Conflict(_))));
        assert!(cl.deleted.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_successful_apply_has_no_rollback_and_records_stay_bounded() {
        let b = Mem::default();
        let cl = Cluster::default();
        let rec = do_apply(&b, &cl).await;
        assert!(rec.failed.is_empty() && !rec.rollback_offered());
        assert!(matches!(
            plan_rollback(&rec, &cl).await,
            Err(StoreError::Conflict(_))
        ));
        for i in 0..30 {
            let mut r = rec.clone();
            r.id = format!("apl-{i}");
            record(&b, r).await.unwrap();
        }
        let all = list(&b, "stack").await.unwrap();
        assert_eq!(all.len(), MAX_PER_BLUEPRINT);
        assert_eq!(all[0].id, "apl-29");
    }

    #[tokio::test]
    async fn an_unrecorded_uid_is_never_rolled_back() {
        let b = Mem::default();
        let cl = Cluster::default();
        cl.add("x-a", "u", &[(LABEL_APPLY, "apl-1")]);
        let rec = ApplyRecord {
            id: "apl-1".into(),
            blueprint: "stack".into(),
            namespace: "dev".into(),
            prefix: "x".into(),
            plan_hash: "h".into(),
            actor: "a".into(),
            at: "t".into(),
            created: vec![CreatedVm {
                name: "x-a".into(),
                uid: String::new(),
            }],
            failed: vec![Failure {
                vm: "x-b".into(),
                reason: "boom".into(),
            }],
            rollback: None,
        };
        record(&b, rec.clone()).await.unwrap();
        let plan = plan_rollback(&rec, &cl).await.unwrap();
        assert!(plan.will_delete.is_empty() && plan.skipped.len() == 1);
    }
}
