// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! SCIM 2.0 (RFC 7643/7644 subset): the identity directory behind `/scim/v2`.
//!
//! Users and groups pushed by an identity provider are kept in one ConfigMap
//! (`veyron-scim`). Deprovisioning a user (DELETE, PATCH or PUT with `active: false`) disables
//! the user and the handler revokes their sessions; the record stays, disabled, so a later SSO
//! sign-in is refused and the history is kept (RFC 7644 would 404 after DELETE: deliberate).
//! A group's display name is mapped to a Veyron role by the same group lists SSO uses.
//!
//! Supported: GET/POST/PUT/PATCH/DELETE on Users and Groups, `filter=<attr> eq "<value>"`,
//! `startIndex`/`count`, ServiceProviderConfig, ResourceTypes, Schemas. Not supported: bulk, sort,
//! ETags, password changes, filter operators other than `eq`, nested groups.

use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const DIRECTORY_CM: &str = "veyron-scim";
pub const MAX_USERS: usize = 2000;
pub const MAX_GROUPS: usize = 500;
pub const MAX_RESULTS: usize = 200;

pub const SCHEMA_USER: &str = "urn:ietf:params:scim:schemas:core:2.0:User";
pub const SCHEMA_GROUP: &str = "urn:ietf:params:scim:schemas:core:2.0:Group";
pub const SCHEMA_LIST: &str = "urn:ietf:params:scim:api:messages:2.0:ListResponse";
pub const SCHEMA_PATCH: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";
pub const SCHEMA_ERROR: &str = "urn:ietf:params:scim:api:messages:2.0:Error";
pub const SCHEMA_SPC: &str = "urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig";
pub const SCHEMA_RT: &str = "urn:ietf:params:scim:schemas:core:2.0:ResourceType";
pub const SCHEMA_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:Schema";

/// Attributes an IdP commonly sends that Veyron does not store: accepted and dropped.
const IGNORED_ATTRS: &[&str] = &[
    "nickname",
    "profileurl",
    "title",
    "usertype",
    "preferredlanguage",
    "locale",
    "timezone",
    "phonenumbers",
    "addresses",
    "ims",
    "photos",
    "entitlements",
    "roles",
    "x509certificates",
    "groups",
    "name.formatted",
    "name.middlename",
    "name.honorificprefix",
    "name.honorificsuffix",
    "meta",
    "id",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Email {
    pub value: String,
    #[serde(default)]
    pub primary: bool,
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ScimUser {
    pub id: String,
    #[serde(default)]
    pub external_id: Option<String>,
    pub user_name: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub given_name: Option<String>,
    #[serde(default)]
    pub family_name: Option<String>,
    #[serde(default)]
    pub emails: Vec<Email>,
    pub active: bool,
    pub created: i64,
    pub modified: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ScimGroup {
    pub id: String,
    #[serde(default)]
    pub external_id: Option<String>,
    pub display_name: String,
    /// User ids.
    #[serde(default)]
    pub members: Vec<String>,
    pub created: i64,
    pub modified: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Directory {
    #[serde(default)]
    pub users: Vec<ScimUser>,
    #[serde(default)]
    pub groups: Vec<ScimGroup>,
}

/// An RFC 7644 error response.
#[derive(Debug, Clone, PartialEq)]
pub struct ScimError {
    pub status: u16,
    pub scim_type: Option<&'static str>,
    pub detail: String,
}

impl ScimError {
    pub fn new(status: u16, scim_type: Option<&'static str>, detail: impl Into<String>) -> Self {
        Self {
            status,
            scim_type,
            detail: detail.into(),
        }
    }
    pub fn invalid(detail: impl Into<String>) -> Self {
        Self::new(400, Some("invalidValue"), detail)
    }
    pub fn not_found(what: &str, id: &str) -> Self {
        Self::new(404, None, format!("{what} '{}' not found", clip(id)))
    }
    pub fn to_json(&self) -> Value {
        let mut v = json!({
            "schemas": [SCHEMA_ERROR],
            "status": self.status.to_string(),
            "detail": self.detail,
        });
        if let Some(t) = self.scim_type {
            v["scimType"] = json!(t);
        }
        v
    }
}

/// Echoing an arbitrary id back in an error would reflect attacker text: clip and strip it.
fn clip(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(64).collect()
}

pub fn new_id() -> String {
    let mut b = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex::encode(b);
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

// ---------------------------------------------------------------- filters

#[derive(Debug, Clone, PartialEq)]
pub struct Filter {
    /// Lowercased attribute path.
    pub attr: String,
    pub value: String,
}

/// `attr eq "value"` only. Anything else is a 400 `invalidFilter`.
pub fn parse_filter(raw: &str) -> Result<Filter, ScimError> {
    let bad = |why: &str| {
        ScimError::new(
            400,
            Some("invalidFilter"),
            format!("unsupported filter: {why}; only `<attribute> eq \"<value>\"` is supported"),
        )
    };
    let raw = raw.trim();
    let (attr, rest) = raw
        .split_once(char::is_whitespace)
        .ok_or_else(|| bad("no operator"))?;
    let rest = rest.trim_start();
    let (op, rest) = rest
        .split_once(char::is_whitespace)
        .ok_or_else(|| bad("no value"))?;
    if !op.eq_ignore_ascii_case("eq") {
        return Err(bad("operator"));
    }
    let rest = rest.trim();
    let value = if rest.starts_with('"') {
        serde_json::from_str::<String>(rest).map_err(|_| bad("value"))?
    } else if matches!(rest, "true" | "false") {
        rest.to_string()
    } else {
        return Err(bad("value"));
    };
    if attr.is_empty()
        || attr.len() > 64
        || !attr
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == ':' || c == '_')
    {
        return Err(bad("attribute"));
    }
    let attr = attr
        .strip_prefix(SCHEMA_USER)
        .or_else(|| attr.strip_prefix(SCHEMA_GROUP))
        .map(|a| a.trim_start_matches(':'))
        .unwrap_or(attr);
    Ok(Filter {
        attr: attr.to_ascii_lowercase(),
        value,
    })
}

fn eq_ci(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

pub fn user_matches(u: &ScimUser, f: &Filter) -> Result<bool, ScimError> {
    Ok(match f.attr.as_str() {
        "id" => u.id == f.value,
        "username" => eq_ci(&u.user_name, &f.value),
        "externalid" => u.external_id.as_deref() == Some(f.value.as_str()),
        "displayname" => u
            .display_name
            .as_deref()
            .is_some_and(|d| eq_ci(d, &f.value)),
        "emails.value" | "emails" => u.emails.iter().any(|e| eq_ci(&e.value, &f.value)),
        "active" => u.active.to_string() == f.value.to_ascii_lowercase(),
        "name.givenname" => u.given_name.as_deref().is_some_and(|d| eq_ci(d, &f.value)),
        "name.familyname" => u.family_name.as_deref().is_some_and(|d| eq_ci(d, &f.value)),
        other => {
            return Err(ScimError::new(
                400,
                Some("invalidFilter"),
                format!("cannot filter users by '{}'", clip(other)),
            ));
        }
    })
}

pub fn group_matches(g: &ScimGroup, f: &Filter) -> Result<bool, ScimError> {
    Ok(match f.attr.as_str() {
        "id" => g.id == f.value,
        "displayname" => eq_ci(&g.display_name, &f.value),
        "externalid" => g.external_id.as_deref() == Some(f.value.as_str()),
        other => {
            return Err(ScimError::new(
                400,
                Some("invalidFilter"),
                format!("cannot filter groups by '{}'", clip(other)),
            ));
        }
    })
}

// ---------------------------------------------------------------- JSON views

fn ts(t: i64) -> String {
    chrono::DateTime::from_timestamp(t, 0)
        .map(|d| d.to_rfc3339())
        .unwrap_or_default()
}

impl Directory {
    pub fn group_names_of(&self, user_id: &str) -> Vec<String> {
        self.groups
            .iter()
            .filter(|g| g.members.iter().any(|m| m == user_id))
            .map(|g| g.display_name.clone())
            .collect()
    }

    /// The directory user an SSO identity (user name or e-mail) refers to.
    pub fn find_identity(&self, identity: &str) -> Option<&ScimUser> {
        self.users
            .iter()
            .find(|u| eq_ci(&u.user_name, identity))
            .or_else(|| {
                self.users
                    .iter()
                    .find(|u| u.emails.iter().any(|e| eq_ci(&e.value, identity)))
            })
    }

    fn user_pos(&self, id: &str) -> Result<usize, ScimError> {
        self.users
            .iter()
            .position(|u| u.id == id)
            .ok_or_else(|| ScimError::not_found("User", id))
    }

    fn group_pos(&self, id: &str) -> Result<usize, ScimError> {
        self.groups
            .iter()
            .position(|g| g.id == id)
            .ok_or_else(|| ScimError::not_found("Group", id))
    }
}

pub fn user_json(u: &ScimUser, dir: &Directory) -> Value {
    let mut v = json!({
        "schemas": [SCHEMA_USER],
        "id": u.id,
        "userName": u.user_name,
        "active": u.active,
        "meta": {
            "resourceType": "User",
            "created": ts(u.created),
            "lastModified": ts(u.modified),
            "location": format!("/scim/v2/Users/{}", u.id),
        },
    });
    if let Some(e) = &u.external_id {
        v["externalId"] = json!(e);
    }
    if let Some(d) = &u.display_name {
        v["displayName"] = json!(d);
    }
    if u.given_name.is_some() || u.family_name.is_some() {
        v["name"] = json!({ "givenName": u.given_name, "familyName": u.family_name });
    }
    if !u.emails.is_empty() {
        v["emails"] = json!(u.emails);
    }
    let groups: Vec<Value> = dir
        .groups
        .iter()
        .filter(|g| g.members.contains(&u.id))
        .map(|g| json!({ "value": g.id, "display": g.display_name, "$ref": format!("/scim/v2/Groups/{}", g.id) }))
        .collect();
    if !groups.is_empty() {
        v["groups"] = json!(groups);
    }
    v
}

pub fn group_json(g: &ScimGroup, dir: &Directory) -> Value {
    let members: Vec<Value> = g
        .members
        .iter()
        .map(|m| {
            let name = dir.users.iter().find(|u| &u.id == m).map(|u| u.user_name.clone());
            json!({ "value": m, "display": name, "$ref": format!("/scim/v2/Users/{m}"), "type": "User" })
        })
        .collect();
    let mut v = json!({
        "schemas": [SCHEMA_GROUP],
        "id": g.id,
        "displayName": g.display_name,
        "members": members,
        "meta": {
            "resourceType": "Group",
            "created": ts(g.created),
            "lastModified": ts(g.modified),
            "location": format!("/scim/v2/Groups/{}", g.id),
        },
    });
    if let Some(e) = &g.external_id {
        v["externalId"] = json!(e);
    }
    v
}

/// A page of `all` (1-based `start_index`). `count` is clamped to [`MAX_RESULTS`].
pub fn list_response(all: Vec<Value>, start_index: Option<usize>, count: Option<usize>) -> Value {
    let total = all.len();
    let start = start_index.unwrap_or(1).max(1);
    let count = count.unwrap_or(100).min(MAX_RESULTS);
    let page: Vec<Value> = all.into_iter().skip(start - 1).take(count).collect();
    json!({
        "schemas": [SCHEMA_LIST],
        "totalResults": total,
        "startIndex": start,
        "itemsPerPage": page.len(),
        "Resources": page,
    })
}

// ---------------------------------------------------------------- values

fn as_bool(v: &Value) -> Result<bool, ScimError> {
    match v {
        Value::Bool(b) => Ok(*b),
        // Azure AD sends "True" / "False" as strings.
        Value::String(s) if s.eq_ignore_ascii_case("true") => Ok(true),
        Value::String(s) if s.eq_ignore_ascii_case("false") => Ok(false),
        _ => Err(ScimError::invalid("'active' must be true or false")),
    }
}

fn as_text(v: &Value, what: &str, max: usize) -> Result<String, ScimError> {
    let s = v
        .as_str()
        .ok_or_else(|| ScimError::invalid(format!("'{what}' must be a string")))?
        .trim();
    if s.chars().count() > max || s.chars().any(char::is_control) {
        return Err(ScimError::invalid(format!(
            "'{what}' is too long or contains control characters"
        )));
    }
    Ok(s.to_string())
}

fn opt_text(v: &Value, what: &str) -> Result<Option<String>, ScimError> {
    if v.is_null() {
        return Ok(None);
    }
    let s = as_text(v, what, 200)?;
    Ok((!s.is_empty()).then_some(s))
}

fn parse_emails(v: &Value) -> Result<Vec<Email>, ScimError> {
    let arr = v
        .as_array()
        .ok_or_else(|| ScimError::invalid("'emails' must be a list"))?;
    let mut out = Vec::new();
    for e in arr {
        let value = match e {
            Value::String(_) => as_text(e, "emails", 254)?,
            Value::Object(o) => {
                as_text(o.get("value").unwrap_or(&Value::Null), "emails.value", 254)?
            }
            _ => return Err(ScimError::invalid("'emails' entries need a value")),
        };
        if value.is_empty() {
            continue;
        }
        out.push(Email {
            value,
            primary: e
                .get("primary")
                .and_then(|p| as_bool(p).ok())
                .unwrap_or(false),
            kind: e.get("type").and_then(Value::as_str).map(str::to_string),
        });
    }
    if out.len() > 10 {
        return Err(ScimError::invalid("at most 10 emails"));
    }
    Ok(out)
}

fn valid_user_name(s: &str) -> Result<(), ScimError> {
    if s.is_empty() {
        return Err(ScimError::new(
            400,
            Some("invalidValue"),
            "userName is required",
        ));
    }
    Ok(())
}

fn strip_urn(key: &str) -> String {
    let k = key.trim();
    let k = k
        .strip_prefix(SCHEMA_USER)
        .or_else(|| k.strip_prefix(SCHEMA_GROUP))
        .map(|r| r.trim_start_matches(':'))
        .unwrap_or(k);
    k.to_ascii_lowercase()
}

/// Sets one user attribute. `key` is lowercased, without schema prefix.
fn set_user_attr(u: &mut ScimUser, key: &str, v: &Value, add: bool) -> Result<(), ScimError> {
    match key {
        "active" => u.active = as_bool(v)?,
        "username" => {
            let s = as_text(v, "userName", 200)?;
            valid_user_name(&s)?;
            u.user_name = s;
        }
        "externalid" => u.external_id = opt_text(v, "externalId")?,
        "displayname" => u.display_name = opt_text(v, "displayName")?,
        "name.givenname" => u.given_name = opt_text(v, "name.givenName")?,
        "name.familyname" => u.family_name = opt_text(v, "name.familyName")?,
        "name" => {
            let o = v
                .as_object()
                .ok_or_else(|| ScimError::invalid("'name' must be an object"))?;
            if let Some(g) = o.get("givenName") {
                u.given_name = opt_text(g, "name.givenName")?;
            }
            if let Some(f) = o.get("familyName") {
                u.family_name = opt_text(f, "name.familyName")?;
            }
        }
        "emails" => {
            let new = parse_emails(v)?;
            if add {
                for e in new {
                    if !u.emails.iter().any(|x| eq_ci(&x.value, &e.value)) {
                        u.emails.push(e);
                    }
                }
            } else {
                u.emails = new;
            }
        }
        k if k.starts_with("emails[") && k.ends_with("].value") => {
            let value = as_text(v, "emails.value", 254)?;
            match u.emails.iter_mut().find(|e| e.primary) {
                Some(e) => e.value = value,
                None => match u.emails.first_mut() {
                    Some(e) => e.value = value,
                    None => u.emails.push(Email {
                        value,
                        primary: true,
                        kind: None,
                    }),
                },
            }
        }
        "password" => {
            return Err(ScimError::new(
                400,
                Some("mutability"),
                "passwords are not accepted: users sign in through SSO",
            ));
        }
        k if IGNORED_ATTRS.contains(&k) || k.starts_with("urn:") => {}
        other => {
            return Err(ScimError::new(
                400,
                Some("invalidPath"),
                format!("unsupported attribute '{}'", clip(other)),
            ));
        }
    }
    Ok(())
}

fn fresh_user(now: i64) -> ScimUser {
    ScimUser {
        id: new_id(),
        external_id: None,
        user_name: String::new(),
        display_name: None,
        given_name: None,
        family_name: None,
        emails: Vec::new(),
        active: true,
        created: now,
        modified: now,
    }
}

/// Applies a whole-resource body (POST or PUT) onto `u`.
fn fill_user(u: &mut ScimUser, body: &Value) -> Result<(), ScimError> {
    let o = body
        .as_object()
        .ok_or_else(|| ScimError::invalid("body must be a JSON object"))?;
    let name = o
        .iter()
        .find(|(k, _)| strip_urn(k) == "username")
        .map(|(_, v)| v)
        .ok_or_else(|| ScimError::invalid("userName is required"))?;
    let (id, created) = (u.id.clone(), u.created);
    // PUT replaces: start from a clean resource, keep identity and creation time.
    *u = fresh_user(created);
    u.id = id;
    u.active = true;
    set_user_attr(u, "username", name, false)?;
    for (k, v) in o {
        let key = strip_urn(k);
        if key == "username" || key == "schemas" {
            continue;
        }
        set_user_attr(u, &key, v, false)?;
    }
    Ok(())
}

fn check_unique_user(dir: &Directory, u: &ScimUser) -> Result<(), ScimError> {
    if dir
        .users
        .iter()
        .any(|o| o.id != u.id && eq_ci(&o.user_name, &u.user_name))
    {
        return Err(ScimError::new(
            409,
            Some("uniqueness"),
            "userName is already in use",
        ));
    }
    if let Some(e) = &u.external_id
        && dir
            .users
            .iter()
            .any(|o| o.id != u.id && o.external_id.as_deref() == Some(e.as_str()))
    {
        return Err(ScimError::new(
            409,
            Some("uniqueness"),
            "externalId is already in use",
        ));
    }
    Ok(())
}

/// What a change did to a user's ability to sign in.
#[derive(Debug, Clone, PartialEq)]
pub struct UserChange {
    pub user: ScimUser,
    /// The user went from active to inactive: revoke their sessions.
    pub deactivated: bool,
}

pub fn create_user(dir: &mut Directory, body: &Value, now: i64) -> Result<UserChange, ScimError> {
    if dir.users.len() >= MAX_USERS {
        return Err(ScimError::invalid(format!(
            "the directory holds at most {MAX_USERS} users"
        )));
    }
    let mut u = fresh_user(now);
    fill_user(&mut u, body)?;
    check_unique_user(dir, &u)?;
    dir.users.push(u.clone());
    Ok(UserChange {
        deactivated: !u.active,
        user: u,
    })
}

pub fn replace_user(
    dir: &mut Directory,
    id: &str,
    body: &Value,
    now: i64,
) -> Result<UserChange, ScimError> {
    let pos = dir.user_pos(id)?;
    let was = dir.users[pos].active;
    let mut u = dir.users[pos].clone();
    fill_user(&mut u, body)?;
    u.modified = now;
    check_unique_user(dir, &u)?;
    dir.users[pos] = u.clone();
    Ok(UserChange {
        deactivated: was && !u.active,
        user: u,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct PatchOp {
    pub op: String,
    pub path: Option<String>,
    pub value: Option<Value>,
}

pub fn parse_patch(body: &Value) -> Result<Vec<PatchOp>, ScimError> {
    let ops = body
        .get("Operations")
        .or_else(|| body.get("operations"))
        .and_then(Value::as_array)
        .ok_or_else(|| {
            ScimError::new(
                400,
                Some("invalidSyntax"),
                "PatchOp needs an Operations list",
            )
        })?;
    if ops.is_empty() || ops.len() > 100 {
        return Err(ScimError::new(
            400,
            Some("invalidSyntax"),
            "PatchOp needs 1 to 100 operations",
        ));
    }
    ops.iter()
        .map(|o| {
            let op = o
                .get("op")
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase)
                .filter(|op| matches!(op.as_str(), "add" | "replace" | "remove"))
                .ok_or_else(|| {
                    ScimError::new(
                        400,
                        Some("invalidSyntax"),
                        "op must be add, replace or remove",
                    )
                })?;
            Ok(PatchOp {
                op,
                path: o
                    .get("path")
                    .and_then(Value::as_str)
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty()),
                value: o.get("value").cloned(),
            })
        })
        .collect()
}

pub fn patch_user(
    dir: &mut Directory,
    id: &str,
    ops: &[PatchOp],
    now: i64,
) -> Result<UserChange, ScimError> {
    let pos = dir.user_pos(id)?;
    let was = dir.users[pos].active;
    let mut u = dir.users[pos].clone();
    for op in ops {
        let add = op.op == "add";
        match (&op.path, &op.value) {
            (None, Some(Value::Object(o))) => {
                if op.op == "remove" {
                    return Err(ScimError::new(400, Some("noTarget"), "remove needs a path"));
                }
                for (k, v) in o {
                    set_user_attr(&mut u, &strip_urn(k), v, add)?;
                }
            }
            (None, _) => {
                return Err(ScimError::new(
                    400,
                    Some("invalidSyntax"),
                    "an operation without a path needs an object value",
                ));
            }
            (Some(p), value) => {
                let key = strip_urn(p);
                if op.op == "remove" {
                    match key.as_str() {
                        "externalid" => u.external_id = None,
                        "displayname" => u.display_name = None,
                        "name.givenname" => u.given_name = None,
                        "name.familyname" => u.family_name = None,
                        "emails" => u.emails.clear(),
                        k if k.starts_with("emails[") => u.emails.clear(),
                        k if IGNORED_ATTRS.contains(&k) => {}
                        _ => {
                            return Err(ScimError::new(
                                400,
                                Some("mutability"),
                                format!("cannot remove '{}'", clip(&key)),
                            ));
                        }
                    }
                } else {
                    let v = value.as_ref().ok_or_else(|| {
                        ScimError::new(400, Some("invalidSyntax"), "add and replace need a value")
                    })?;
                    set_user_attr(&mut u, &key, v, add)?;
                }
            }
        }
    }
    u.modified = now;
    check_unique_user(dir, &u)?;
    dir.users[pos] = u.clone();
    Ok(UserChange {
        deactivated: was && !u.active,
        user: u,
    })
}

/// DELETE: disable (see the module docs). The record stays.
pub fn deprovision_user(dir: &mut Directory, id: &str, now: i64) -> Result<UserChange, ScimError> {
    let pos = dir.user_pos(id)?;
    let was = dir.users[pos].active;
    dir.users[pos].active = false;
    dir.users[pos].modified = now;
    Ok(UserChange {
        deactivated: was,
        user: dir.users[pos].clone(),
    })
}

// ---------------------------------------------------------------- groups

fn member_ids(dir: &Directory, v: &Value) -> Result<Vec<String>, ScimError> {
    let arr = v
        .as_array()
        .ok_or_else(|| ScimError::invalid("'members' must be a list"))?;
    let mut out: Vec<String> = Vec::new();
    for m in arr {
        let id = m
            .get("value")
            .and_then(Value::as_str)
            .ok_or_else(|| ScimError::invalid("each member needs a value (a user id)"))?;
        if !dir.users.iter().any(|u| u.id == id) {
            return Err(ScimError::invalid(format!(
                "member '{}' is not a known user",
                clip(id)
            )));
        }
        if !out.iter().any(|x| x == id) {
            out.push(id.to_string());
        }
    }
    Ok(out)
}

fn check_unique_group(dir: &Directory, g: &ScimGroup) -> Result<(), ScimError> {
    if dir
        .groups
        .iter()
        .any(|o| o.id != g.id && eq_ci(&o.display_name, &g.display_name))
    {
        return Err(ScimError::new(
            409,
            Some("uniqueness"),
            "displayName is already in use",
        ));
    }
    Ok(())
}

fn fill_group(dir: &Directory, g: &mut ScimGroup, body: &Value) -> Result<(), ScimError> {
    let o = body
        .as_object()
        .ok_or_else(|| ScimError::invalid("body must be a JSON object"))?;
    g.display_name = as_text(
        o.get("displayName").unwrap_or(&Value::Null),
        "displayName",
        200,
    )?;
    if g.display_name.is_empty() {
        return Err(ScimError::invalid("displayName is required"));
    }
    g.external_id = o
        .get("externalId")
        .map(|v| opt_text(v, "externalId"))
        .transpose()?
        .flatten();
    g.members = match o.get("members") {
        Some(m) => member_ids(dir, m)?,
        None => Vec::new(),
    };
    Ok(())
}

pub fn create_group(dir: &mut Directory, body: &Value, now: i64) -> Result<ScimGroup, ScimError> {
    if dir.groups.len() >= MAX_GROUPS {
        return Err(ScimError::invalid(format!(
            "the directory holds at most {MAX_GROUPS} groups"
        )));
    }
    let mut g = ScimGroup {
        id: new_id(),
        external_id: None,
        display_name: String::new(),
        members: Vec::new(),
        created: now,
        modified: now,
    };
    fill_group(dir, &mut g, body)?;
    check_unique_group(dir, &g)?;
    dir.groups.push(g.clone());
    Ok(g)
}

pub fn replace_group(
    dir: &mut Directory,
    id: &str,
    body: &Value,
    now: i64,
) -> Result<ScimGroup, ScimError> {
    let pos = dir.group_pos(id)?;
    let mut g = dir.groups[pos].clone();
    fill_group(dir, &mut g, body)?;
    g.modified = now;
    check_unique_group(dir, &g)?;
    dir.groups[pos] = g.clone();
    Ok(g)
}

pub fn patch_group(
    dir: &mut Directory,
    id: &str,
    ops: &[PatchOp],
    now: i64,
) -> Result<ScimGroup, ScimError> {
    let pos = dir.group_pos(id)?;
    let mut g = dir.groups[pos].clone();
    for op in ops {
        let path = op.path.as_deref().map(str::to_ascii_lowercase);
        match path.as_deref() {
            None => {
                let o = op
                    .value
                    .as_ref()
                    .and_then(Value::as_object)
                    .filter(|_| op.op != "remove")
                    .ok_or_else(|| {
                        ScimError::new(
                            400,
                            Some("invalidSyntax"),
                            "an operation without a path needs an object value",
                        )
                    })?;
                for (k, v) in o {
                    match strip_urn(k).as_str() {
                        "displayname" => g.display_name = as_text(v, "displayName", 200)?,
                        "members" => {
                            let ids = member_ids(dir, v)?;
                            if op.op == "add" {
                                for i in ids {
                                    if !g.members.contains(&i) {
                                        g.members.push(i);
                                    }
                                }
                            } else {
                                g.members = ids;
                            }
                        }
                        "externalid" => g.external_id = opt_text(v, "externalId")?,
                        "id" | "meta" => {}
                        other => {
                            return Err(ScimError::new(
                                400,
                                Some("invalidPath"),
                                format!("unsupported attribute '{}'", clip(other)),
                            ));
                        }
                    }
                }
            }
            Some("displayname") => {
                let v = op.value.as_ref().ok_or_else(|| {
                    ScimError::new(400, Some("invalidSyntax"), "displayName needs a value")
                })?;
                g.display_name = as_text(v, "displayName", 200)?;
            }
            Some("externalid") => {
                g.external_id = match &op.value {
                    Some(v) if op.op != "remove" => opt_text(v, "externalId")?,
                    _ => None,
                }
            }
            Some("members") => match (op.op.as_str(), &op.value) {
                ("remove", None) => g.members.clear(),
                ("remove", Some(v)) => {
                    let ids: Vec<String> = v
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|m| {
                                    m.get("value").and_then(Value::as_str).map(str::to_string)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    g.members.retain(|m| !ids.contains(m));
                }
                ("add", Some(v)) => {
                    for i in member_ids(dir, v)? {
                        if !g.members.contains(&i) {
                            g.members.push(i);
                        }
                    }
                }
                ("replace", Some(v)) => g.members = member_ids(dir, v)?,
                _ => {
                    return Err(ScimError::new(
                        400,
                        Some("invalidSyntax"),
                        "members operation needs a value",
                    ));
                }
            },
            // members[value eq "<id>"] (remove one member)
            Some(p) if p.starts_with("members[") && p.ends_with(']') => {
                if op.op != "remove" {
                    return Err(ScimError::new(
                        400,
                        Some("invalidPath"),
                        "a members filter path is only valid for remove",
                    ));
                }
                let inner = &p["members[".len()..p.len() - 1];
                let f = parse_filter(inner)?;
                if f.attr != "value" {
                    return Err(ScimError::new(
                        400,
                        Some("invalidPath"),
                        "members can be selected by value only",
                    ));
                }
                // The filter text was lowercased; ids are lowercase hex, so compare case-insensitively.
                g.members.retain(|m| !eq_ci(m, &f.value));
            }
            Some(other) => {
                return Err(ScimError::new(
                    400,
                    Some("invalidPath"),
                    format!("unsupported attribute '{}'", clip(other)),
                ));
            }
        }
    }
    if g.display_name.is_empty() {
        return Err(ScimError::invalid("displayName is required"));
    }
    g.modified = now;
    check_unique_group(dir, &g)?;
    dir.groups[pos] = g.clone();
    Ok(g)
}

pub fn delete_group(dir: &mut Directory, id: &str) -> Result<(), ScimError> {
    let pos = dir.group_pos(id)?;
    dir.groups.remove(pos);
    Ok(())
}

// ---------------------------------------------------------------- discovery documents

pub fn service_provider_config() -> Value {
    json!({
        "schemas": [SCHEMA_SPC],
        "documentationUri": "https://github.com/zyvorai/veyron/blob/main/docs/identity.md",
        "patch": { "supported": true },
        "bulk": { "supported": false, "maxOperations": 0, "maxPayloadSize": 0 },
        "filter": { "supported": true, "maxResults": MAX_RESULTS },
        "changePassword": { "supported": false },
        "sort": { "supported": false },
        "etag": { "supported": false },
        "authenticationSchemes": [{
            "type": "oauthbearertoken",
            "name": "Bearer token",
            "description": "A SCIM token created in Veyron Settings. It is valid for /scim/v2 only.",
            "primary": true
        }],
        "meta": { "resourceType": "ServiceProviderConfig", "location": "/scim/v2/ServiceProviderConfig" },
    })
}

pub fn resource_types() -> Vec<Value> {
    vec![
        json!({
            "schemas": [SCHEMA_RT], "id": "User", "name": "User", "endpoint": "/Users",
            "description": "Veyron SSO user", "schema": SCHEMA_USER,
            "meta": { "resourceType": "ResourceType", "location": "/scim/v2/ResourceTypes/User" },
        }),
        json!({
            "schemas": [SCHEMA_RT], "id": "Group", "name": "Group", "endpoint": "/Groups",
            "description": "Veyron role group", "schema": SCHEMA_GROUP,
            "meta": { "resourceType": "ResourceType", "location": "/scim/v2/ResourceTypes/Group" },
        }),
    ]
}

fn attr(name: &str, ty: &str, required: bool, unique: &str, desc: &str) -> Value {
    json!({ "name": name, "type": ty, "multiValued": false, "required": required, "caseExact": false,
            "mutability": "readWrite", "returned": "default", "uniqueness": unique, "description": desc })
}

fn complex(name: &str, multi: bool, desc: &str, subs: Vec<Value>) -> Value {
    let mut a = attr(name, "complex", false, "none", desc);
    a["multiValued"] = json!(multi);
    a["subAttributes"] = json!(subs);
    a
}

pub fn schemas() -> Vec<Value> {
    vec![
        json!({
            "schemas": [SCHEMA_SCHEMA], "id": SCHEMA_USER, "name": "User",
            "description": "Veyron SSO user. Attributes not listed here are accepted and dropped.",
            "attributes": [
                attr("userName", "string", true, "server", "Sign-in identity; matched to the SSO e-mail or preferred_username"),
                attr("externalId", "string", false, "server", "Identifier in the identity provider"),
                attr("displayName", "string", false, "none", "Name shown in the console"),
                attr("active", "boolean", false, "none", "false disables sign-in and revokes sessions"),
                complex("name", false, "givenName and familyName", vec![attr("givenName", "string", false, "none", ""), attr("familyName", "string", false, "none", "")]),
                complex("emails", true, "E-mail addresses", vec![attr("value", "string", false, "none", ""), attr("primary", "boolean", false, "none", ""), attr("type", "string", false, "none", "")]),
            ],
            "meta": { "resourceType": "Schema", "location": format!("/scim/v2/Schemas/{SCHEMA_USER}") },
        }),
        json!({
            "schemas": [SCHEMA_SCHEMA], "id": SCHEMA_GROUP, "name": "Group",
            "description": "Veyron role group. The display name maps to a role through the SSO group lists.",
            "attributes": [
                attr("displayName", "string", true, "server", "Group name; matched to VEYRON_OIDC_GROUP_* and VEYRON_OIDC_ROLE_MAP"),
                attr("externalId", "string", false, "server", "Identifier in the identity provider"),
                complex("members", true, "User members (nested groups are not supported)", vec![attr("value", "string", true, "none", "User id")]),
            ],
            "meta": { "resourceType": "Schema", "location": format!("/scim/v2/Schemas/{SCHEMA_GROUP}") },
        }),
    ]
}

// ---------------------------------------------------------------- storage

pub type DirError = crate::api::identity_store::ModifyError<ScimError>;

pub async fn read_directory(client: &kube::Client, ns: &str) -> Result<Directory, String> {
    crate::api::identity_store::read_doc(client, ns, DIRECTORY_CM).await
}

pub async fn edit_directory<R>(
    client: &kube::Client,
    ns: &str,
    edit: impl FnMut(&mut Directory) -> Result<R, ScimError>,
) -> Result<R, DirError> {
    crate::api::identity_store::modify_doc(client, ns, DIRECTORY_CM, edit).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(name: &str) -> Value {
        json!({ "schemas": [SCHEMA_USER], "userName": name, "externalId": format!("ext-{name}"),
                "displayName": name, "name": {"givenName": "A", "familyName": "B"},
                "emails": [{"value": format!("{name}@example.com"), "primary": true}], "active": true })
    }

    fn dir_with(names: &[&str]) -> Directory {
        let mut d = Directory::default();
        for n in names {
            create_user(&mut d, &body(n), 10).unwrap();
        }
        d
    }

    #[test]
    fn filter_eq_only() {
        let f = parse_filter(r#"userName eq "Bob@Example.com""#).unwrap();
        assert_eq!(
            f,
            Filter {
                attr: "username".into(),
                value: "Bob@Example.com".into()
            }
        );
        assert!(parse_filter("active eq true").is_ok());
        for bad in [
            "userName co \"x\"",
            "userName eq x",
            "userName",
            "a eq \"x\" and b eq \"y\"",
            "",
            "bad attr eq \"x\"",
        ] {
            let e = parse_filter(bad).unwrap_err();
            assert_eq!(
                (e.status, e.scim_type),
                (400, Some("invalidFilter")),
                "{bad}"
            );
        }
    }

    #[test]
    fn filter_matches_user_name_case_insensitively() {
        let d = dir_with(&["bob"]);
        let f = parse_filter(r#"userName eq "BOB""#).unwrap();
        assert!(user_matches(&d.users[0], &f).unwrap());
        let f = parse_filter(r#"emails.value eq "bob@example.com""#).unwrap();
        assert!(user_matches(&d.users[0], &f).unwrap());
        let f = parse_filter(r#"title eq "x""#).unwrap();
        assert!(user_matches(&d.users[0], &f).is_err());
    }

    #[test]
    fn create_enforces_uniqueness_and_required_fields() {
        let mut d = dir_with(&["bob"]);
        let e = create_user(&mut d, &body("BOB"), 11).unwrap_err();
        assert_eq!((e.status, e.scim_type), (409, Some("uniqueness")));
        let e = create_user(&mut d, &json!({"displayName": "x"}), 11).unwrap_err();
        assert_eq!(e.status, 400);
        let e = create_user(&mut d, &json!({"userName": "x", "password": "p"}), 11).unwrap_err();
        assert_eq!(e.scim_type, Some("mutability"));
        let e = create_user(&mut d, &json!({"userName": "x", "bogus": 1}), 11).unwrap_err();
        assert_eq!(e.scim_type, Some("invalidPath"));
        assert_eq!(d.users.len(), 1);
    }

    #[test]
    fn ignored_attributes_are_accepted_and_dropped() {
        let mut d = Directory::default();
        let c = create_user(
            &mut d,
            &json!({"userName": "x", "title": "Boss", "phoneNumbers": [{"value": "1"}]}),
            1,
        )
        .unwrap();
        assert!(user_json(&c.user, &d).get("title").is_none());
    }

    #[test]
    fn put_replaces_and_reports_deactivation() {
        let mut d = dir_with(&["bob"]);
        let id = d.users[0].id.clone();
        let mut b = body("bob");
        b["active"] = json!(false);
        b["displayName"] = json!("Bobby");
        let c = replace_user(&mut d, &id, &b, 20).unwrap();
        assert!(c.deactivated);
        assert_eq!(c.user.display_name.as_deref(), Some("Bobby"));
        // Already inactive: not a new deactivation.
        assert!(!replace_user(&mut d, &id, &b, 21).unwrap().deactivated);
        assert_eq!(
            replace_user(&mut d, "nope", &b, 21).unwrap_err().status,
            404
        );
    }

    #[test]
    fn patch_active_accepts_azure_string_booleans() {
        let mut d = dir_with(&["bob"]);
        let id = d.users[0].id.clone();
        let ops = parse_patch(&json!({"schemas": [SCHEMA_PATCH], "Operations": [{"op": "Replace", "path": "active", "value": "False"}]})).unwrap();
        let c = patch_user(&mut d, &id, &ops, 30).unwrap();
        assert!(c.deactivated && !c.user.active);
        let ops = parse_patch(&json!({"Operations": [{"op": "replace", "value": {"active": true, "name.givenName": "Z"}}]})).unwrap();
        let c = patch_user(&mut d, &id, &ops, 31).unwrap();
        assert!(c.user.active && !c.deactivated);
        assert_eq!(c.user.given_name.as_deref(), Some("Z"));
    }

    #[test]
    fn patch_rejects_garbage() {
        let mut d = dir_with(&["bob"]);
        let id = d.users[0].id.clone();
        assert!(parse_patch(&json!({})).is_err());
        assert!(parse_patch(&json!({"Operations": [{"op": "move"}]})).is_err());
        let ops = parse_patch(
            &json!({"Operations": [{"op": "replace", "path": "active", "value": "maybe"}]}),
        )
        .unwrap();
        assert_eq!(patch_user(&mut d, &id, &ops, 1).unwrap_err().status, 400);
        let ops =
            parse_patch(&json!({"Operations": [{"op": "remove", "path": "userName"}]})).unwrap();
        assert_eq!(
            patch_user(&mut d, &id, &ops, 1).unwrap_err().scim_type,
            Some("mutability")
        );
        // A failed patch changes nothing.
        assert!(d.users[0].active);
    }

    #[test]
    fn delete_is_deprovision() {
        let mut d = dir_with(&["bob"]);
        let id = d.users[0].id.clone();
        let c = deprovision_user(&mut d, &id, 40).unwrap();
        assert!(c.deactivated && !d.users[0].active);
        assert!(!deprovision_user(&mut d, &id, 41).unwrap().deactivated);
        assert!(d.find_identity("BOB").is_some_and(|u| !u.active));
    }

    #[test]
    fn groups_members_and_patch() {
        let mut d = dir_with(&["bob", "amy"]);
        let (bob, amy) = (d.users[0].id.clone(), d.users[1].id.clone());
        let g = create_group(
            &mut d,
            &json!({"displayName": "veyron-admins", "members": [{"value": bob}]}),
            1,
        )
        .unwrap();
        assert_eq!(d.group_names_of(&bob), vec!["veyron-admins".to_string()]);
        assert!(d.group_names_of(&amy).is_empty());
        let e = create_group(&mut d, &json!({"displayName": "VEYRON-ADMINS"}), 2).unwrap_err();
        assert_eq!(e.status, 409);
        let e = create_group(
            &mut d,
            &json!({"displayName": "x", "members": [{"value": "ghost"}]}),
            2,
        )
        .unwrap_err();
        assert_eq!(e.scim_type, Some("invalidValue"));
        let ops = parse_patch(
            &json!({"Operations": [{"op": "add", "path": "members", "value": [{"value": amy}]}]}),
        )
        .unwrap();
        assert_eq!(
            patch_group(&mut d, &g.id, &ops, 3).unwrap().members.len(),
            2
        );
        let ops = parse_patch(&json!({"Operations": [{"op": "remove", "path": format!("members[value eq \"{bob}\"]")}]})).unwrap();
        assert_eq!(
            patch_group(&mut d, &g.id, &ops, 4).unwrap().members,
            vec![amy.clone()]
        );
        let ops =
            parse_patch(&json!({"Operations": [{"op": "remove", "path": "members"}]})).unwrap();
        assert!(
            patch_group(&mut d, &g.id, &ops, 5)
                .unwrap()
                .members
                .is_empty()
        );
        let ops = parse_patch(
            &json!({"Operations": [{"op": "replace", "path": "displayName", "value": "ops"}]}),
        )
        .unwrap();
        assert_eq!(
            patch_group(&mut d, &g.id, &ops, 6).unwrap().display_name,
            "ops"
        );
        delete_group(&mut d, &g.id).unwrap();
        assert_eq!(delete_group(&mut d, &g.id).unwrap_err().status, 404);
    }

    #[test]
    fn list_response_paginates_and_clamps() {
        let all: Vec<Value> = (0..5).map(|i| json!(i)).collect();
        let r = list_response(all.clone(), Some(2), Some(2));
        assert_eq!(
            (
                r["totalResults"].clone(),
                r["startIndex"].clone(),
                r["itemsPerPage"].clone()
            ),
            (json!(5), json!(2), json!(2))
        );
        assert_eq!(r["Resources"], json!([1, 2]));
        assert_eq!(
            list_response(all.clone(), Some(0), None)["startIndex"],
            json!(1)
        );
        assert_eq!(
            list_response(all, Some(99), Some(0))["itemsPerPage"],
            json!(0)
        );
    }

    #[test]
    fn error_json_shape_and_no_reflection() {
        let e = ScimError::not_found("User", "a\nb");
        let j = e.to_json();
        assert_eq!(j["schemas"][0], SCHEMA_ERROR);
        assert_eq!(j["status"], "404");
        assert!(!j["detail"].as_str().unwrap().contains('\n'));
    }

    #[test]
    fn discovery_documents_are_consistent() {
        assert_eq!(service_provider_config()["patch"]["supported"], true);
        assert_eq!(service_provider_config()["bulk"]["supported"], false);
        assert_eq!(resource_types().len(), 2);
        assert_eq!(schemas().len(), 2);
        assert!(new_id().len() == 36);
    }
}
