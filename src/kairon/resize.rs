// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Planning for a CPU/memory resize of a Kairon Machine: cold (stop, patch, start) or hot
//! (grow-only, inside the Machine's `maxCpu`/`maxMemory`). Pure, so it is unit tested
//! without a cluster.

use super::{MachineResources, parse_cpu, parse_quantity_bytes};

/// Same ceiling as VM create.
pub const MAX_VCPUS: u32 = 256;

/// RFC 1123 label, for namespaces and Machine names in request paths.
pub fn valid_dns_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ResizeMode {
    Cold,
    Hot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResizePlan {
    pub mode: ResizeMode,
    /// Target vCPUs / memory after the resize (unchanged values carried over).
    pub cpus: u32,
    pub memory: String,
    /// Cold resize of a running Machine: stop, patch, start.
    pub needs_power_cycle: bool,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResizeError {
    Invalid(String),
    /// The requested mode cannot be done; the message says what to do instead.
    Conflict(String),
}

impl ResizeError {
    pub fn message(&self) -> &str {
        match self {
            ResizeError::Invalid(m) | ResizeError::Conflict(m) => m,
        }
    }
}

/// Decide how to resize. `requested` is `cold`, `hot` or `auto` (None = auto). Auto never
/// reboots a running VM behind the caller's back: it goes hot when that is possible and
/// otherwise refuses with a message asking for an explicit `cold`.
pub fn plan_resize(
    current: &MachineResources,
    running: bool,
    cpus: Option<u32>,
    memory: Option<&str>,
    requested: Option<&str>,
) -> Result<ResizePlan, ResizeError> {
    if cpus.is_none() && memory.is_none() {
        return Err(ResizeError::Invalid(
            "at least one of cpus or memory is required".into(),
        ));
    }
    if current.cpu.trim().is_empty() || current.memory.trim().is_empty() {
        return Err(ResizeError::Conflict(
            "the Machine's current size is not resolved yet (spec.resources is empty); \
             wait for kairon-controller to resolve its instance type"
                .into(),
        ));
    }
    let cur_cpu = parse_cpu(&current.cpu).max(1);
    let cur_mem = parse_quantity_bytes(&current.memory).unwrap_or(0);
    let new_cpu = cpus.unwrap_or(cur_cpu);
    if !(1..=MAX_VCPUS).contains(&new_cpu) {
        return Err(ResizeError::Invalid(format!(
            "cpus must be between 1 and {MAX_VCPUS}"
        )));
    }
    let (new_mem_str, new_mem) = match memory {
        Some(m) => {
            let b = parse_quantity_bytes(m)
                .filter(|b| *b >= 128 << 20)
                .ok_or_else(|| {
                    ResizeError::Invalid(
                        "memory must be a quantity of at least 128Mi, e.g. 4Gi".into(),
                    )
                })?;
            (m.trim().to_string(), b)
        }
        None => (current.memory.clone(), cur_mem),
    };
    if new_cpu == cur_cpu && new_mem == cur_mem {
        return Err(ResizeError::Invalid(
            "requested size equals the current size".into(),
        ));
    }
    let mode = requested.unwrap_or("auto");
    if !matches!(mode, "auto" | "cold" | "hot") {
        return Err(ResizeError::Invalid(
            "mode must be one of auto, cold, hot".into(),
        ));
    }

    let hot_check = || -> Result<(), String> {
        if new_cpu < cur_cpu || new_mem < cur_mem {
            return Err(
                "hot resize is grow-only; shrinking needs mode \"cold\" (the VM restarts)".into(),
            );
        }
        if new_cpu > cur_cpu {
            match current.max_cpu.as_deref().map(parse_cpu) {
                Some(max) if new_cpu <= max => {}
                Some(max) => {
                    return Err(format!(
                        "{new_cpu} vCPUs exceeds this Machine's maxCpu ({max}); use mode \"cold\""
                    ));
                }
                None => {
                    return Err(
                        "this Machine was created without maxCpu, so CPUs cannot be \
                                hot-added; use mode \"cold\""
                            .into(),
                    );
                }
            }
        }
        if new_mem > cur_mem {
            match current.max_memory.as_deref().and_then(parse_quantity_bytes) {
                Some(max) if new_mem <= max => {}
                Some(_) => {
                    return Err(format!(
                        "{new_mem_str} exceeds this Machine's maxMemory ({}); use mode \"cold\"",
                        current.max_memory.as_deref().unwrap_or("")
                    ));
                }
                None => {
                    return Err(
                        "this Machine was created without maxMemory, so memory cannot \
                                be hot-added; use mode \"cold\""
                            .into(),
                    );
                }
            }
        }
        Ok(())
    };

    let mut notes = Vec::new();
    let plan = |mode, power_cycle: bool, notes: Vec<String>| ResizePlan {
        mode,
        cpus: new_cpu,
        memory: new_mem_str.clone(),
        needs_power_cycle: power_cycle,
        notes,
    };
    match (mode, running) {
        // A stopped Machine has no live guest: any size change is a plain spec edit.
        (_, false) => {
            if mode == "hot" {
                notes.push("Machine is not running; applied as a cold resize".into());
            }
            Ok(plan(ResizeMode::Cold, false, notes))
        }
        ("cold", true) => {
            notes.push("the VM is stopped, resized and started again".into());
            Ok(plan(ResizeMode::Cold, true, notes))
        }
        ("hot", true) => hot_check()
            .map(|_| plan(ResizeMode::Hot, false, notes))
            .map_err(ResizeError::Conflict),
        (_, true) => hot_check()
            .map(|_| plan(ResizeMode::Hot, false, notes))
            .map_err(|why| {
                ResizeError::Conflict(format!(
                    "cannot resize live: {why}. Auto never restarts a running VM"
                ))
            }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dns_labels() {
        assert!(valid_dns_label("my-vm1"));
        assert!(!valid_dns_label("My"));
        assert!(!valid_dns_label("a.b"));
        assert!(!valid_dns_label("-a"));
        assert!(!valid_dns_label(""));
    }

    fn res(cpu: &str, mem: &str, max_cpu: Option<&str>, max_mem: Option<&str>) -> MachineResources {
        MachineResources {
            cpu: cpu.into(),
            memory: mem.into(),
            max_cpu: max_cpu.map(Into::into),
            max_memory: max_mem.map(Into::into),
            ..Default::default()
        }
    }

    #[test]
    fn stopped_machine_resizes_cold_with_no_power_cycle() {
        let p = plan_resize(&res("2", "4Gi", None, None), false, Some(1), None, None).unwrap();
        assert_eq!(p.mode, ResizeMode::Cold);
        assert!(!p.needs_power_cycle);
        assert_eq!((p.cpus, p.memory.as_str()), (1, "4Gi"));
    }

    #[test]
    fn running_auto_goes_hot_within_ceiling() {
        let cur = res("2", "4Gi", Some("8"), Some("16Gi"));
        let p = plan_resize(&cur, true, Some(4), Some("8Gi"), None).unwrap();
        assert_eq!(p.mode, ResizeMode::Hot);
        assert!(!p.needs_power_cycle);
    }

    #[test]
    fn running_auto_refuses_rather_than_rebooting() {
        let cur = res("2", "4Gi", Some("4"), Some("8Gi"));
        for (c, m) in [(Some(8), None), (None, Some("16Gi")), (Some(1), None)] {
            let e = plan_resize(&cur, true, c, m, None).unwrap_err();
            assert!(matches!(e, ResizeError::Conflict(_)), "{c:?} {m:?}");
            assert!(e.message().contains("cold"));
        }
    }

    #[test]
    fn hot_requires_ceiling_on_machine() {
        let cur = res("2", "4Gi", None, None);
        let e = plan_resize(&cur, true, Some(4), None, Some("hot")).unwrap_err();
        assert!(e.message().contains("maxCpu"));
        let e = plan_resize(&cur, true, None, Some("8Gi"), Some("hot")).unwrap_err();
        assert!(e.message().contains("maxMemory"));
    }

    #[test]
    fn running_cold_power_cycles_and_can_shrink() {
        let cur = res("4", "8Gi", None, None);
        let p = plan_resize(&cur, true, Some(2), Some("4Gi"), Some("cold")).unwrap();
        assert_eq!(p.mode, ResizeMode::Cold);
        assert!(p.needs_power_cycle);
    }

    #[test]
    fn rejects_bad_input() {
        let cur = res("2", "4Gi", None, None);
        assert!(matches!(
            plan_resize(&cur, false, None, None, None),
            Err(ResizeError::Invalid(_))
        ));
        assert!(matches!(
            plan_resize(&cur, false, Some(0), None, None),
            Err(ResizeError::Invalid(_))
        ));
        assert!(matches!(
            plan_resize(&cur, false, Some(257), None, None),
            Err(ResizeError::Invalid(_))
        ));
        assert!(matches!(
            plan_resize(&cur, false, None, Some("x"), None),
            Err(ResizeError::Invalid(_))
        ));
        assert!(matches!(
            plan_resize(&cur, false, Some(2), Some("4Gi"), None),
            Err(ResizeError::Invalid(_))
        ));
        assert!(matches!(
            plan_resize(&cur, false, Some(3), None, Some("warm")),
            Err(ResizeError::Invalid(_))
        ));
    }

    #[test]
    fn unresolved_current_size_is_a_conflict() {
        let e = plan_resize(&res("", "", None, None), false, Some(2), None, None).unwrap_err();
        assert!(matches!(e, ResizeError::Conflict(_)));
    }

    #[test]
    fn hot_on_stopped_notes_cold() {
        let p = plan_resize(
            &res("2", "4Gi", None, None),
            false,
            Some(4),
            None,
            Some("hot"),
        )
        .unwrap();
        assert_eq!(p.mode, ResizeMode::Cold);
        assert!(!p.notes.is_empty());
    }
}
