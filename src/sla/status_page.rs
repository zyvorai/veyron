// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The public status page: what an admin defines, and the small slice of it the world may see.
//!
//! An admin names the page, maps each component to a machine, a machine group or a tenant, writes
//! incident notes and can override a component's status by hand (who and when are stamped by the
//! server). The page is **off by default**. Publishing needs an Admin, the plan hash of what was
//! previewed and the page title typed in full.
//!
//! What the public endpoints return is built by [`build_public`] and nothing else: the page title
//! and description, each component's name, status and last update, and each incident's title, text,
//! status, last update and the names of the components it affects. Machine, group and tenant names,
//! namespaces, addresses, override reasons and the names of admins never appear. A component shows
//! its source name only when the admin ticked `exposeSource` on it (the namespace is never shown).
//! Every string is escaped by [`escape`] in the HTML and is a JSON string in the JSON. Nothing the
//! page holds is a URL and nothing is fetched: there is no SSRF surface.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::timeline::Chunk;
use crate::timeline::query::{self, rfc};

use super::{Class, classify};

pub const CM_NAME: &str = "veyron-status-page";
pub const KEY: &str = "page.json";
pub const TYPE_VALUE: &str = "status-page";

pub const STATUSES: &[&str] = &[
    "operational",
    "degraded",
    "partial_outage",
    "major_outage",
    "maintenance",
];
pub const INCIDENT_STATUSES: &[&str] = &["investigating", "identified", "monitoring", "resolved"];
pub const SOURCE_KINDS: &[&str] = &["machine", "group", "tenant"];

pub const MAX_COMPONENTS: usize = 50;
pub const MAX_INCIDENTS: usize = 50;
const MAX_TITLE: usize = 80;
const MAX_DESCRIPTION: usize = 300;
const MAX_NAME: usize = 60;
const MAX_INCIDENT_BODY: usize = 1000;
const MAX_REASON: usize = 200;
const MAX_OVERRIDE_MINUTES: i64 = 7 * 24 * 60;
/// A resolved incident stays on the public page this long.
const RESOLVED_VISIBLE: i64 = 7 * 86_400;
const MAX_PUBLIC_INCIDENTS: usize = 20;

pub const NOTE: &str = "Status comes from the Time Machine recording (the latest frame) or from a manual override. It is a snapshot of what Veyron saw, not a synthetic probe of the service behind the machine.";

// ------------------------------------------------------------------ stored model

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Source {
    /// `machine`, `group` or `tenant`.
    pub kind: String,
    /// The machine's namespace; empty for a group or tenant.
    #[serde(default)]
    pub namespace: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Override {
    pub status: String,
    /// Why. Stays private: it is never on the public page.
    pub reason: String,
    pub by: String,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Component {
    pub id: String,
    /// Shown publicly.
    pub name: String,
    pub source: Source,
    /// Show the source's kind and name (never the namespace) next to the component.
    #[serde(default)]
    pub expose_source: bool,
    #[serde(default, rename = "override", skip_serializing_if = "Option::is_none")]
    pub manual: Option<Override>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Incident {
    pub id: String,
    pub title: String,
    pub body: String,
    pub status: String,
    #[serde(default)]
    pub component_ids: Vec<String>,
    pub created_at: String,
    pub created_by: String,
    pub updated_at: String,
    pub updated_by: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPage {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub components: Vec<Component>,
    #[serde(default)]
    pub incidents: Vec<Incident>,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub updated_by: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub published_by: String,
    #[serde(default)]
    pub published_at: String,
}

// ------------------------------------------------------------------ edit input

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentInput {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub source: Source,
    #[serde(default)]
    pub expose_source: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncidentInput {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub component_ids: Vec<String>,
}

/// What an admin sends to change the page. Overrides, who/when stamps and `enabled` are not in it:
/// the server owns them.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditInput {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub components: Vec<ComponentInput>,
    #[serde(default)]
    pub incidents: Vec<IncidentInput>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageError {
    Invalid(String),
    Conflict(String),
}

impl std::fmt::Display for PageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PageError::Invalid(m) | PageError::Conflict(m) => f.write_str(m),
        }
    }
}

fn invalid<T>(m: impl Into<String>) -> Result<T, PageError> {
    Err(PageError::Invalid(m.into()))
}

// ------------------------------------------------------------------ validation

/// Text an admin typed: trimmed, within `max` characters, no control characters (a newline only
/// when `multiline`) and no characters that reorder or hide text.
pub fn clean(s: &str, max: usize, multiline: bool, what: &str) -> Result<String, PageError> {
    let s = s.replace("\r\n", "\n");
    let s = s.trim();
    if s.chars().count() > max {
        return invalid(format!("{what} is at most {max} characters"));
    }
    for c in s.chars() {
        let hidden = matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}');
        if hidden || (c.is_control() && !(multiline && c == '\n')) {
            return invalid(format!("{what} has a control or hidden character"));
        }
    }
    Ok(s.to_string())
}

fn id_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 40
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_string();
    out.chars()
        .take(40)
        .collect::<String>()
        .trim_end_matches('-')
        .to_string()
}

fn dns_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
        && !s.starts_with(['-', '.'])
        && !s.ends_with(['-', '.'])
}

fn check_source(s: &Source) -> Result<(), PageError> {
    if !SOURCE_KINDS.contains(&s.kind.as_str()) {
        return invalid("A component's source is a machine, a group or a tenant");
    }
    if !dns_ok(&s.name) {
        return invalid(format!("'{}' is not a valid {} name", s.name, s.kind));
    }
    match s.kind.as_str() {
        "machine" if !dns_ok(&s.namespace) => invalid("A machine source needs its namespace"),
        "group" | "tenant" if !s.namespace.is_empty() => {
            invalid("Only a machine source has a namespace")
        }
        _ => Ok(()),
    }
}

/// Applies an admin's edit to the stored page. Keeps `enabled`, the publication stamps and every
/// component's override; stamps who and when on what changed.
pub fn apply_edit(
    old: &StatusPage,
    input: EditInput,
    actor: &str,
    now: DateTime<Utc>,
) -> Result<StatusPage, PageError> {
    let now_s = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let title = clean(&input.title, MAX_TITLE, false, "The title")?;
    if title.is_empty() {
        return invalid("The page needs a title");
    }
    let description = clean(&input.description, MAX_DESCRIPTION, true, "The description")?;
    if input.components.len() > MAX_COMPONENTS {
        return invalid(format!("At most {MAX_COMPONENTS} components"));
    }
    if input.incidents.len() > MAX_INCIDENTS {
        return invalid(format!("At most {MAX_INCIDENTS} incidents"));
    }

    let mut components = Vec::new();
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    for c in &input.components {
        let name = clean(&c.name, MAX_NAME, false, "A component name")?;
        if name.is_empty() {
            return invalid("Every component needs a name");
        }
        if !names.insert(name.to_lowercase()) {
            return invalid(format!("Two components are named '{name}'"));
        }
        let id = if c.id.trim().is_empty() {
            slug(&name)
        } else {
            c.id.trim().to_string()
        };
        if !id_ok(&id) {
            return invalid(format!(
                "'{id}' is not a valid component id (lowercase letters, digits and '-')"
            ));
        }
        if !ids.insert(id.clone()) {
            return invalid(format!("Two components have the id '{id}'"));
        }
        check_source(&c.source)?;
        let manual = old
            .components
            .iter()
            .find(|o| o.id == id)
            .and_then(|o| o.manual.clone());
        components.push(Component {
            id,
            name,
            source: c.source.clone(),
            expose_source: c.expose_source,
            manual,
        });
    }

    let mut incidents = Vec::new();
    let mut inc_ids = BTreeSet::new();
    for (i, n) in input.incidents.iter().enumerate() {
        let title = clean(&n.title, MAX_TITLE, false, "An incident title")?;
        if title.is_empty() {
            return invalid("Every incident needs a title");
        }
        let body = clean(&n.body, MAX_INCIDENT_BODY, true, "An incident text")?;
        if !INCIDENT_STATUSES.contains(&n.status.as_str()) {
            return invalid(format!(
                "An incident's status is one of {}",
                INCIDENT_STATUSES.join(", ")
            ));
        }
        if let Some(bad) = n.component_ids.iter().find(|c| !ids.contains(*c)) {
            return invalid(format!(
                "Incident '{title}' names an unknown component '{bad}'"
            ));
        }
        let mut component_ids = n.component_ids.clone();
        component_ids.sort();
        component_ids.dedup();
        let id = if n.id.trim().is_empty() {
            format!("inc-{}-{i}", now.timestamp())
        } else {
            n.id.trim().to_string()
        };
        if !id_ok(&id) {
            return invalid(format!("'{id}' is not a valid incident id"));
        }
        if !inc_ids.insert(id.clone()) {
            return invalid(format!("Two incidents have the id '{id}'"));
        }
        let prior = old.incidents.iter().find(|o| o.id == id);
        let same = prior.is_some_and(|o| {
            o.title == title
                && o.body == body
                && o.status == n.status
                && o.component_ids == component_ids
        });
        let (created_at, created_by, updated_at, updated_by) = match prior {
            Some(o) if same => (
                o.created_at.clone(),
                o.created_by.clone(),
                o.updated_at.clone(),
                o.updated_by.clone(),
            ),
            Some(o) => (
                o.created_at.clone(),
                o.created_by.clone(),
                now_s.clone(),
                actor.to_string(),
            ),
            None => (
                now_s.clone(),
                actor.to_string(),
                now_s.clone(),
                actor.to_string(),
            ),
        };
        incidents.push(Incident {
            id,
            title,
            body,
            status: n.status.clone(),
            component_ids,
            created_at,
            created_by,
            updated_at,
            updated_by,
        });
    }

    Ok(StatusPage {
        enabled: old.enabled,
        title,
        description,
        components,
        incidents,
        revision: old.revision + 1,
        updated_by: actor.to_string(),
        updated_at: now_s,
        published_by: old.published_by.clone(),
        published_at: old.published_at.clone(),
    })
}

/// Sets a manual override on a component. The reason is required and stays private.
pub fn set_override(
    old: &StatusPage,
    component: &str,
    status: &str,
    reason: &str,
    expires_in_minutes: Option<i64>,
    actor: &str,
    now: DateTime<Utc>,
) -> Result<StatusPage, PageError> {
    if !STATUSES.contains(&status) {
        return invalid(format!("The status is one of {}", STATUSES.join(", ")));
    }
    let reason = clean(reason, MAX_REASON, false, "The reason")?;
    if reason.is_empty() {
        return invalid(
            "Say why the status is set by hand: it is kept with your name and the time",
        );
    }
    if let Some(m) = expires_in_minutes
        && !(1..=MAX_OVERRIDE_MINUTES).contains(&m)
    {
        return invalid(format!(
            "It can last 1 to {MAX_OVERRIDE_MINUTES} minutes, or until cleared"
        ));
    }
    let mut page = old.clone();
    let Some(c) = page.components.iter_mut().find(|c| c.id == component) else {
        return invalid(format!("No component '{component}'"));
    };
    c.manual = Some(Override {
        status: status.to_string(),
        reason,
        by: actor.to_string(),
        at: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        expires_at: expires_in_minutes.map(|m| {
            (now + Duration::minutes(m)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        }),
    });
    stamp(&mut page, actor, now);
    Ok(page)
}

pub fn clear_override(
    old: &StatusPage,
    component: &str,
    actor: &str,
    now: DateTime<Utc>,
) -> Result<StatusPage, PageError> {
    let mut page = old.clone();
    let Some(c) = page.components.iter_mut().find(|c| c.id == component) else {
        return invalid(format!("No component '{component}'"));
    };
    if c.manual.take().is_none() {
        return invalid(format!("Component '{component}' has no manual override"));
    }
    stamp(&mut page, actor, now);
    Ok(page)
}

fn stamp(page: &mut StatusPage, actor: &str, now: DateTime<Utc>) {
    page.revision += 1;
    page.updated_by = actor.to_string();
    page.updated_at = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
}

/// Hash of everything the page publishes or derives it from. The preview returns it; publishing
/// must quote it, so what goes live is what was looked at.
pub fn config_hash(page: &StatusPage) -> String {
    let basis = serde_json::json!({
        "title": page.title,
        "description": page.description,
        "components": page.components,
        "incidents": page.incidents,
    });
    hex::encode(Sha256::digest(basis.to_string().as_bytes()))
}

/// Turns the page on. Needs the hash from the preview and the page title typed in full.
pub fn publish(
    old: &StatusPage,
    plan_hash: &str,
    confirm: &str,
    actor: &str,
    now: DateTime<Utc>,
) -> Result<StatusPage, PageError> {
    if old.enabled {
        return Err(PageError::Conflict("The page is already published".into()));
    }
    if old.components.is_empty() {
        return invalid("Add at least one component before publishing");
    }
    if confirm != old.title {
        return invalid(format!(
            "Type the page title exactly to publish: '{}'",
            old.title
        ));
    }
    if plan_hash != config_hash(old) {
        return Err(PageError::Conflict(
            "The page changed since the preview (or the plan hash is wrong): preview it again"
                .into(),
        ));
    }
    let mut page = old.clone();
    page.enabled = true;
    page.published_by = actor.to_string();
    page.published_at = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    stamp(&mut page, actor, now);
    Ok(page)
}

pub fn unpublish(
    old: &StatusPage,
    actor: &str,
    now: DateTime<Utc>,
) -> Result<StatusPage, PageError> {
    if !old.enabled {
        return Err(PageError::Conflict("The page is not published".into()));
    }
    let mut page = old.clone();
    page.enabled = false;
    stamp(&mut page, actor, now);
    Ok(page)
}

pub fn to_data(p: &StatusPage) -> BTreeMap<String, String> {
    BTreeMap::from([(
        KEY.to_string(),
        serde_json::to_string(p).unwrap_or_default(),
    )])
}

pub fn from_data(d: &BTreeMap<String, String>) -> Option<StatusPage> {
    serde_json::from_str(d.get(KEY)?).ok()
}

// ------------------------------------------------------------------ leak warnings

fn has_ipv4(text: &str) -> bool {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .any(|tok| {
            let parts: Vec<&str> = tok.trim_matches('.').split('.').collect();
            parts.len() == 4
                && parts.iter().all(|p| {
                    !p.is_empty() && p.len() <= 3 && p.parse::<u16>().is_ok_and(|n| n <= 255)
                })
        })
}

/// Things in the public text that look like they should not be there. Warnings, not errors: the
/// admin decides. Checked in the preview.
pub fn leak_warnings(page: &StatusPage) -> Vec<String> {
    let mut fields: Vec<(String, &str)> = vec![
        ("The title".into(), page.title.as_str()),
        ("The description".into(), page.description.as_str()),
    ];
    for c in &page.components {
        fields.push((format!("Component '{}'", c.name), c.name.as_str()));
    }
    for i in &page.incidents {
        fields.push((format!("Incident '{}' title", i.title), i.title.as_str()));
        fields.push((format!("Incident '{}' text", i.title), i.body.as_str()));
    }
    let mut internal: BTreeSet<String> = BTreeSet::new();
    for c in page.components.iter().filter(|c| !c.expose_source) {
        for s in [&c.source.name, &c.source.namespace] {
            if s.len() >= 3 {
                internal.insert(s.to_lowercase());
            }
        }
    }
    let mut out = Vec::new();
    for (what, text) in fields {
        if has_ipv4(text) {
            out.push(format!(
                "{what} contains something that looks like an IP address"
            ));
        }
        let lower = text.to_lowercase();
        if lower.contains(".svc") || lower.contains("cluster.local") {
            out.push(format!("{what} mentions an internal cluster host name"));
        }
        for s in &internal {
            if lower.contains(s.as_str()) {
                out.push(format!(
                    "{what} contains '{s}', the name or namespace of a machine, group or tenant behind a component"
                ));
            }
        }
    }
    out
}

// ------------------------------------------------------------------ deriving status

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Derived {
    pub status: &'static str,
    /// Unix time the status last changed in the recording (or the last frame when it is unknown).
    pub since: Option<i64>,
}

/// `operational` when nothing measured is down, `major_outage` when everything is, `degraded` up to
/// a fifth down and `partial_outage` above that; `unknown` when no member is measured.
pub fn status_of(classes: &[Class]) -> &'static str {
    let up = classes.iter().filter(|c| **c == Class::Up).count();
    let down = classes.iter().filter(|c| **c == Class::Down).count();
    let eligible = up + down;
    if eligible == 0 {
        "unknown"
    } else if down == 0 {
        "operational"
    } else if down == eligible {
        "major_outage"
    } else if down * 5 <= eligible {
        "degraded"
    } else {
        "partial_outage"
    }
}

/// Current status of every component from the recording. `members` maps a component id to the
/// `ns/name` keys of its machines. With no frame, or a last frame older than two intervals, the
/// status is `unknown`: the page never claims what it has not seen.
pub fn derive(
    chunks: &[Chunk],
    now_t: i64,
    members: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeMap<String, Derived> {
    let mut cur: BTreeMap<String, (&'static str, i64)> = BTreeMap::new();
    let mut last: Option<(i64, u32)> = None;
    query::replay(chunks, |e, st| {
        for (id, keys) in members {
            let classes: Vec<Class> = keys
                .iter()
                .filter_map(|k| st.machines.get(k))
                .map(classify)
                .collect();
            let s = status_of(&classes);
            match cur.get(id) {
                Some((p, _)) if *p == s => {}
                _ => {
                    cur.insert(id.clone(), (s, e.t));
                }
            }
        }
        last = Some((e.t, e.iv));
    });
    let stale = last.is_none_or(|(t, iv)| now_t - t > 2 * i64::from(iv.max(1)));
    members
        .keys()
        .map(|id| {
            let d = match (cur.get(id), stale) {
                (Some((_, since)), true) => Derived {
                    status: "unknown",
                    since: Some(last.map_or(*since, |l| l.0)),
                },
                (Some((s, since)), false) => Derived {
                    status: s,
                    since: Some(*since),
                },
                (None, _) => Derived {
                    status: "unknown",
                    since: None,
                },
            };
            (id.clone(), d)
        })
        .collect()
}

// ------------------------------------------------------------------ the public view

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicComponent {
    pub name: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_update: Option<String>,
    /// Only when the admin chose to show it: `machine web-1`, `group web`, `tenant acme`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicIncident {
    pub title: String,
    pub text: String,
    pub status: String,
    pub updated_at: String,
    pub components: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicPage {
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub generated_at: String,
    pub overall: String,
    pub components: Vec<PublicComponent>,
    pub incidents: Vec<PublicIncident>,
}

fn rank(status: &str) -> u8 {
    match status {
        "major_outage" => 5,
        "partial_outage" => 4,
        "degraded" => 3,
        "maintenance" => 2,
        "unknown" => 1,
        _ => 0,
    }
}

fn override_active(o: &Override, now: DateTime<Utc>) -> bool {
    match &o.expires_at {
        None => true,
        Some(e) => DateTime::parse_from_rfc3339(e).is_ok_and(|e| e.with_timezone(&Utc) > now),
    }
}

/// A component's status and when it last changed: the manual override while one is in force,
/// otherwise what the recording shows.
pub fn effective(
    c: &Component,
    derived: Option<&Derived>,
    now: DateTime<Utc>,
) -> (String, Option<String>) {
    if let Some(o) = c.manual.as_ref().filter(|o| override_active(o, now)) {
        return (o.status.clone(), Some(o.at.clone()));
    }
    match derived {
        Some(d) => (d.status.to_string(), d.since.map(rfc)),
        None => ("unknown".to_string(), None),
    }
}

/// The only way a page becomes public text. Written as an allow-list on purpose.
pub fn build_public(
    page: &StatusPage,
    derived: &BTreeMap<String, Derived>,
    now: DateTime<Utc>,
) -> PublicPage {
    let components: Vec<PublicComponent> = page
        .components
        .iter()
        .map(|c| {
            let (status, last_update) = effective(c, derived.get(&c.id), now);
            PublicComponent {
                name: c.name.clone(),
                status,
                last_update,
                source: c
                    .expose_source
                    .then(|| format!("{} {}", c.source.kind, c.source.name)),
            }
        })
        .collect();
    let overall = components
        .iter()
        .map(|c| c.status.as_str())
        .max_by_key(|s| rank(s))
        .unwrap_or("unknown")
        .to_string();
    let mut shown: Vec<&Incident> = page
        .incidents
        .iter()
        .filter(|i| {
            i.status != "resolved"
                || DateTime::parse_from_rfc3339(&i.updated_at)
                    .is_ok_and(|t| now.signed_duration_since(t).num_seconds() <= RESOLVED_VISIBLE)
        })
        .collect();
    shown.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    shown.truncate(MAX_PUBLIC_INCIDENTS);
    let incidents = shown
        .into_iter()
        .map(|i| PublicIncident {
            title: i.title.clone(),
            text: i.body.clone(),
            status: i.status.clone(),
            updated_at: i.updated_at.clone(),
            components: i
                .component_ids
                .iter()
                .filter_map(|id| page.components.iter().find(|c| &c.id == id))
                .map(|c| c.name.clone())
                .collect(),
        })
        .collect();
    PublicPage {
        title: page.title.clone(),
        description: page.description.clone(),
        generated_at: rfc(now.timestamp()),
        overall,
        components,
        incidents,
    }
}

// ------------------------------------------------------------------ HTML

/// HTML-escapes text for element content and quoted attributes.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '`' => out.push_str("&#96;"),
            c => out.push(c),
        }
    }
    out
}

pub fn status_label(s: &str) -> &'static str {
    match s {
        "operational" => "Operational",
        "degraded" => "Degraded performance",
        "partial_outage" => "Partial outage",
        "major_outage" => "Major outage",
        "maintenance" => "Under maintenance",
        "investigating" => "Investigating",
        "identified" => "Identified",
        "monitoring" => "Monitoring",
        "resolved" => "Resolved",
        _ => "Status unavailable",
    }
}

fn status_class(s: &str) -> &'static str {
    match s {
        "operational" | "resolved" => "ok",
        "degraded" | "maintenance" | "monitoring" => "warn",
        "partial_outage" | "major_outage" | "investigating" | "identified" => "bad",
        _ => "unk",
    }
}

/// The page as one HTML document: no script, no external resource, every value escaped. The CSP the
/// endpoint sends forbids everything but this inline style.
pub fn render_html(p: &PublicPage) -> String {
    let mut h = String::new();
    h.push_str("<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">");
    h.push_str("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">");
    h.push_str("<meta name=\"robots\" content=\"noindex\">");
    h.push_str(&format!("<title>{}</title>", escape(&p.title)));
    h.push_str(
        "<style>body{font:16px/1.5 system-ui,sans-serif;max-width:46rem;margin:2rem auto;padding:0 1rem;color:#1d1d1f}\
h1{font-size:1.6rem;margin:0 0 .25rem}.d{color:#555;margin:0 0 1rem;white-space:pre-wrap}\
.o{padding:.75rem 1rem;border-radius:.5rem;margin:1rem 0;font-weight:600}\
.c{display:flex;justify-content:space-between;gap:1rem;padding:.6rem 0;border-bottom:1px solid #ddd}\
.s{font-weight:600;white-space:nowrap}.ok{color:#116329}.warn{color:#8a5a00}.bad{color:#b3261e}.unk{color:#555}\
.bg-ok{background:#e6f4ea}.bg-warn{background:#fff4d6}.bg-bad{background:#fde7e5}.bg-unk{background:#eee}\
.m{color:#555;font-size:.85rem}.i{margin:1rem 0;padding:.75rem 1rem;border:1px solid #ddd;border-radius:.5rem}\
.i p{white-space:pre-wrap;margin:.4rem 0}h2{font-size:1.15rem;margin-top:1.5rem}</style></head><body>",
    );
    h.push_str(&format!("<h1>{}</h1>", escape(&p.title)));
    if !p.description.is_empty() {
        h.push_str(&format!("<p class=\"d\">{}</p>", escape(&p.description)));
    }
    h.push_str(&format!(
        "<div class=\"o bg-{}\">{}</div>",
        status_class(&p.overall),
        status_label(&p.overall)
    ));
    h.push_str("<h2>Components</h2>");
    for c in &p.components {
        h.push_str("<div class=\"c\"><div>");
        h.push_str(&escape(&c.name));
        if let Some(s) = &c.source {
            h.push_str(&format!(" <span class=\"m\">({})</span>", escape(s)));
        }
        if let Some(t) = &c.last_update {
            h.push_str(&format!("<div class=\"m\">Last update {}</div>", escape(t)));
        }
        h.push_str(&format!(
            "</div><div class=\"s {}\">{}</div></div>",
            status_class(&c.status),
            status_label(&c.status)
        ));
    }
    if !p.incidents.is_empty() {
        h.push_str("<h2>Incidents</h2>");
        for i in &p.incidents {
            h.push_str(&format!(
                "<div class=\"i\"><strong>{}</strong> <span class=\"s {}\">{}</span>",
                escape(&i.title),
                status_class(&i.status),
                status_label(&i.status)
            ));
            if !i.text.is_empty() {
                h.push_str(&format!("<p>{}</p>", escape(&i.text)));
            }
            let mut meta = format!("Updated {}", escape(&i.updated_at));
            if !i.components.is_empty() {
                let names: Vec<String> = i.components.iter().map(|n| escape(n)).collect();
                meta.push_str(&format!(" · Affects {}", names.join(", ")));
            }
            h.push_str(&format!("<div class=\"m\">{meta}</div></div>"));
        }
    }
    h.push_str(&format!(
        "<p class=\"m\">Generated {}</p></body></html>",
        escape(&p.generated_at)
    ));
    h
}

/// Sent with the HTML page: nothing may load or run, and nothing may frame it.
pub const HTML_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

// ------------------------------------------------------------------ throttle

/// A fixed-window cap on the unauthenticated endpoint, over every caller together. It sits on top
/// of the per-address limiter every request already goes through, which a caller spreading over
/// many addresses (or forging a forwarded address) would not hit.
pub struct Throttle {
    max: u32,
    window_secs: i64,
    inner: Mutex<(i64, u32)>,
}

impl Throttle {
    pub const fn new(max: u32, window_secs: i64) -> Self {
        Throttle {
            max,
            window_secs,
            inner: Mutex::new((0, 0)),
        }
    }

    /// `Ok` when the request may go on, otherwise the seconds to wait.
    pub fn check_at(&self, now: i64) -> Result<(), i64> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if now - g.0 >= self.window_secs || now < g.0 {
            *g = (now, 0);
        }
        if g.1 >= self.max {
            return Err((g.0 + self.window_secs - now).max(1));
        }
        g.1 += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
