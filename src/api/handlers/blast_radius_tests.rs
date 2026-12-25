// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use super::*;
use serde_json::{Value, json};

fn from<T: serde::de::DeserializeOwned>(v: Value) -> T {
    serde_json::from_value(v).unwrap()
}

fn pod_of(name: &str, owner: Option<(&str, &str, &str)>, ready: bool) -> Pod {
    let owners = owner.map(|(kind, name, uid)| {
        json!([{"apiVersion": "apps/v1", "kind": kind, "name": name, "uid": uid, "controller": true}])
    });
    from(json!({
        "metadata": {"name": name, "namespace": "shop", "labels": {"app": "web"}, "ownerReferences": owners},
        "spec": {"containers": [{"name": "c"}], "volumes": [
            {"name": "data", "persistentVolumeClaim": {"claimName": "web-data"}},
            {"name": "tmp", "emptyDir": {}}]},
        "status": {"conditions": [{"type": "Ready", "status": if ready { "True" } else { "False" }}]},
    }))
}

fn web_service() -> Service {
    from(json!({
        "metadata": {"name": "web", "namespace": "shop"},
        "spec": {"type": "NodePort", "selector": {"app": "web"}, "ports": [{"port": 80, "nodePort": 30080}]},
    }))
}

fn users(pods: Vec<Pod>) -> Users {
    Users {
        pods: Ok(pods),
        deployments: Ok(vec![]),
        statefulsets: Ok(vec![]),
        daemonsets: Ok(vec![]),
        machines: Ok(vec![]),
    }
}

fn deployment() -> Deployment {
    from(json!({
        "metadata": {"name": "web", "namespace": "shop", "uid": "d1"},
        "spec": {"replicas": 1, "selector": {"matchLabels": {"app": "web"}},
            "template": {"metadata": {"labels": {"app": "web"}}, "spec": {"containers": [{"name": "c"}]}}},
    }))
}

fn facts(pods: Vec<Pod>) -> WorkloadFacts {
    WorkloadFacts {
        workload: Workload::Deployment(Box::new(deployment())),
        services: Ok(vec![web_service()]),
        ingresses: Ok(vec![]),
        replicasets: Ok(vec![from(
            json!({"metadata": {"name": "web-1", "uid": "rs1",
            "ownerReferences": [{"apiVersion": "apps/v1", "kind": "Deployment", "name": "web", "uid": "d1", "controller": true}]}}),
        )]),
        hpas: Ok(vec![]),
        claims: Ok(vec![]),
        pvs: BTreeMap::new(),
        users: users(pods),
    }
}

fn find<'a>(s: &'a [Section], id: &str) -> &'a Section {
    s.iter().find(|s| s.id == id).unwrap()
}

fn text(s: &Section) -> String {
    s.items
        .iter()
        .map(|i| i.text.as_str())
        .collect::<Vec<_>>()
        .join(" | ")
}

#[test]
fn stopping_the_only_pods_behind_a_service_leaves_it_without_endpoints() {
    let mine = pod_of("web-1-a", Some(("ReplicaSet", "web-1", "rs1")), true);
    let out = workload("shop", Action::Stop, &facts(vec![mine]));
    let s = find(&out, "services");
    assert!(text(s).contains("node port 30080"), "{}", text(s));
    assert!(text(s).contains("no ready endpoints"), "{}", text(s));
    assert!(s.could_not_check.is_empty());
}

#[test]
fn another_ready_pod_keeps_the_service_and_an_unready_one_does_not() {
    let mine = pod_of("web-1-a", Some(("ReplicaSet", "web-1", "rs1")), true);
    let other = pod_of("canary", None, true);
    let out = workload("shop", Action::Stop, &facts(vec![mine.clone(), other]));
    assert!(text(find(&out, "services")).contains("keeps 1 other ready pod"));
    let sick = pod_of("canary", None, false);
    let out = workload("shop", Action::Stop, &facts(vec![mine, sick]));
    assert!(text(find(&out, "services")).contains("no ready endpoints"));
}

#[test]
fn a_failed_read_is_named_and_never_reads_as_nothing_affected() {
    let mut f = facts(vec![]);
    f.services = Err("not permitted".into());
    let out = workload("shop", Action::Stop, &f);
    let s = find(&out, "services");
    assert_eq!(s.could_not_check, ["Services: not permitted"]);

    let mut f = facts(vec![]);
    f.users.pods = Err("not permitted".into());
    let out = workload("shop", Action::Stop, &f);
    let s = find(&out, "services");
    assert!(text(s).contains("could not be checked"), "{}", text(s));
    assert!(!text(s).contains("no ready endpoints"));

    // Not knowing its ReplicaSets means not knowing which pods are its own.
    let mut f = facts(vec![pod_of(
        "web-1-a",
        Some(("ReplicaSet", "web-1", "rs1")),
        true,
    )]);
    f.replicasets = Err("boom".into());
    let out = workload("shop", Action::Stop, &f);
    assert!(!text(find(&out, "services")).contains("keeps"));
    assert!(!find(&out, "services").could_not_check.is_empty());

    let mut f = facts(vec![]);
    f.hpas = Err("boom".into());
    let out = workload("shop", Action::Scale(3), &f);
    assert_eq!(
        find(&out, "controller").could_not_check,
        ["autoscalers: boom"]
    );
}

#[test]
fn a_pod_without_a_controller_does_not_come_back() {
    let f = PodFacts {
        pod: pod_of("lone", None, true),
        services: Ok(vec![web_service()]),
        ingresses: Err("not permitted".into()),
        users: users(vec![pod_of("lone", None, true)]),
    };
    let out = pod("shop", &f);
    assert!(text(find(&out, "controller")).contains("gone for good"));
    assert!(text(find(&out, "volumes")).contains("emptyDir"));
    assert!(text(find(&out, "volumes")).contains("Claim web-data is kept"));
    assert_eq!(
        find(&out, "services").could_not_check,
        ["Ingresses: not permitted"]
    );
}

fn claim() -> PersistentVolumeClaim {
    from(
        json!({"metadata": {"name": "web-data", "namespace": "shop"}, "spec": {"volumeName": "pv1"}}),
    )
}

fn pv(policy: &str) -> BTreeMap<String, Read<PersistentVolume>> {
    BTreeMap::from([(
        "pv1".to_string(),
        Ok(from(
            json!({"metadata": {"name": "pv1"}, "spec": {"persistentVolumeReclaimPolicy": policy}}),
        )),
    )])
}

#[test]
fn deleting_a_claim_says_who_uses_it_and_what_happens_to_the_data() {
    let mut f = VolumeFacts {
        claim: claim(),
        pvs: pv("Delete"),
        users: users(vec![pod_of("web-1-a", None, true)]),
    };
    f.users.machines = Ok(vec![from(json!({
        "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
        "metadata": {"name": "db", "namespace": "shop"},
        "spec": {"image": {}, "disks": [{"name": "d", "claimName": "web-data"}]}}))]);
    let out = volume("shop", &f);
    let used = text(find(&out, "users"));
    assert!(
        used.contains("pod web-1-a") && used.contains("VM db"),
        "{used}"
    );
    assert!(text(find(&out, "volumes")).contains("data are deleted"));
    f.pvs = pv("Retain");
    assert!(text(find(&volume("shop", &f), "volumes")).contains("data are kept"));
    f.pvs = BTreeMap::from([("pv1".to_string(), Err("not permitted".to_string()))]);
    let out = volume("shop", &f);
    assert!(!find(&out, "volumes").could_not_check.is_empty());
    assert!(text(find(&out, "volumes")).contains("could not be checked"));
}

#[test]
fn a_vm_reports_the_services_on_its_address_its_forwards_and_dependents() {
    let machine: Machine = from(json!({
        "apiVersion": "kairon.zyvor.dev/v1beta1", "kind": "Machine",
        "metadata": {"name": "db", "namespace": "shop", "uid": "m1"},
        "spec": {"image": {}, "network": {"forwards": [{"hostPort": 2222, "guestPort": 22}]},
            "disks": [{"name": "d", "claimName": "web-data"}]},
        "status": {"guestIP": "10.0.0.5", "nodeName": "n1"}}));
    let mut f = VmFacts {
        machine,
        services: Ok(vec![from(
            json!({"metadata": {"name": "db-veyron-xp"}, "spec": {"type": "NodePort", "ports": [{"port": 22, "nodePort": 31000}]}}),
        )]),
        slices: Ok(vec![from(
            json!({"metadata": {"name": "s", "labels": {"kubernetes.io/service-name": "db-veyron-xp"}},
            "addressType": "IPv4", "endpoints": [{"addresses": ["10.0.0.5"]}]}),
        )]),
        ingresses: Ok(vec![]),
        claims: Ok(vec![claim()]),
        users: users(vec![]),
        dependents: Ok(vec!["shop/api".into()]),
    };
    let out = vm("shop", Action::Delete, &f);
    let s = text(find(&out, "services"));
    assert!(
        s.contains("31000") && s.contains("no working endpoint"),
        "{s}"
    );
    assert!(s.contains("Port 2222 on n1"), "{s}");
    assert!(text(find(&out, "volumes")).contains("Claim web-data is kept"));
    assert!(text(find(&out, "dependents")).contains("shop/api"));
    f.claims = Err("not permitted".into());
    let out = vm("shop", Action::Delete, &f);
    let v = text(find(&out, "volumes"));
    assert!(
        v.contains("could not be checked") && !v.contains("Claim web-data is kept"),
        "{v}"
    );
}

#[test]
fn removing_an_app_keeps_its_volume_unless_asked() {
    let f = AppFacts {
        service: Ok(Some(web_service())),
        ingresses: Ok(vec![]),
        claim: Ok(Some(claim())),
        pvs: pv("Delete"),
        users: users(vec![]),
    };
    assert!(text(find(&app("shop", "web", false, &f), "volumes")).contains("is kept"));
    let v = text(find(&app("shop", "web", true, &f), "volumes"));
    assert!(
        v.contains("is deleted") && v.contains("data are deleted"),
        "{v}"
    );
}
