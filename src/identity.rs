use std::{collections::HashSet, env, io, process::Command};

use serde::Deserialize;

use crate::schema::AgentInfo;

pub const SESSION_ID_ENV: &str = "AGENT_QUESTION_SESSION_ID";
pub const SESSION_FILE_ENV: &str = "AGENT_QUESTION_SESSION_FILE";
pub const AGENT_ID_SESSION_ENV: &str = "AGENT_ID_SESSION_ID";

#[derive(Debug, Deserialize)]
struct AgentIdExtensionEntry {
    data: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct AgentIdAssignment {
    session_id: String,
    name: String,
    slug: String,
    cwd: Option<String>,
    #[serde(default)]
    extensions: std::collections::BTreeMap<String, AgentIdExtensionEntry>,
}

impl AgentIdAssignment {
    fn session_file(&self) -> Option<String> {
        self.extensions
            .get("omp")
            .and_then(|entry| entry.data.as_ref())
            .and_then(|data| data.get("session_file"))
            .and_then(|value| value.as_str())
            .map(ToOwned::to_owned)
    }
}

/// Best-effort lookup against the `agent-id` CLI.
///
/// Returns `None` if `agent-id` is not installed, returns a non-zero exit status
/// (for example an unregistered session), or produces unparseable JSON.
fn lookup_agent_id(identifier: &str) -> Option<AgentIdAssignment> {
    let trimmed = identifier.trim();
    if trimmed.is_empty() {
        return None;
    }

    let output = match Command::new("agent-id")
        .args(["lookup", trimmed, "--json"])
        .output()
    {
        Ok(output) => output,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(_) => return None,
    };

    if !output.status.success() {
        return None;
    }

    serde_json::from_slice::<AgentIdAssignment>(&output.stdout).ok()
}

fn non_empty_env(name: &str) -> Option<String> {
    env::var(name).ok().and_then(|value| {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

fn clean_opt(value: Option<&str>) -> Option<String> {
    value.and_then(|text| {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

/// Resolve [`AgentInfo`] for a newly created question request.
///
/// Priority:
/// 1. Explicit flags (`explicit_agent_id`, `explicit_session_id`, `explicit_session_file`, `explicit_cwd`)
/// 2. Environment variables (`AGENT_QUESTION_SESSION_ID`, `AGENT_ID_SESSION_ID`, `AGENT_QUESTION_SESSION_FILE`)
/// 3. Optional `agent-id lookup` enrichment (provides `slug`, `name`, `session_id`, `session_file`, `cwd`)
/// 4. Direct session ID fallback when `agent-id` is unavailable or the session is unregistered.
pub fn resolve_agent(
    explicit_agent_id: Option<&str>,
    explicit_session_id: Option<&str>,
    explicit_session_file: Option<&str>,
    explicit_cwd: Option<&str>,
) -> AgentInfo {
    let explicit_agent = clean_opt(explicit_agent_id);
    let session_id = clean_opt(explicit_session_id)
        .or_else(|| non_empty_env(SESSION_ID_ENV))
        .or_else(|| non_empty_env(AGENT_ID_SESSION_ENV));
    let session_file = clean_opt(explicit_session_file).or_else(|| non_empty_env(SESSION_FILE_ENV));
    let default_cwd = clean_opt(explicit_cwd).or_else(|| {
        env::current_dir()
            .ok()
            .map(|path| path.display().to_string())
    });

    let lookup_key = explicit_agent.as_deref().or(session_id.as_deref());
    let assignment = lookup_key.and_then(lookup_agent_id);

    if let Some(identity) = assignment {
        let resolved_session_id = session_id.or(Some(identity.session_id.clone()));
        let resolved_session_file = session_file.or_else(|| identity.session_file());
        let resolved_cwd = clean_opt(explicit_cwd).or(identity.cwd).or(default_cwd);
        AgentInfo {
            id: identity.slug.clone(),
            session_id: resolved_session_id,
            name: Some(identity.name),
            slug: Some(identity.slug),
            session_file: resolved_session_file,
            cwd: resolved_cwd,
        }
    } else {
        let fallback_id = explicit_agent
            .or_else(|| session_id.clone())
            .unwrap_or_else(|| "unknown".to_string());
        AgentInfo {
            id: fallback_id,
            session_id,
            name: None,
            slug: None,
            session_file,
            cwd: default_cwd,
        }
    }
}

/// Matcher for `--agent` filtering across session IDs, slugs, and canonical names.
#[derive(Debug, Clone)]
pub struct AgentMatcher {
    candidates: HashSet<String>,
}

impl AgentMatcher {
    pub fn from_query(query: &str) -> Self {
        let trimmed = query.trim();
        let mut candidates = HashSet::new();
        if !trimmed.is_empty() {
            candidates.insert(trimmed.to_string());
            if let Some(identity) = lookup_agent_id(trimmed) {
                candidates.insert(identity.slug);
                candidates.insert(identity.name);
                candidates.insert(identity.session_id);
            }
        }
        Self { candidates }
    }

    pub fn matches(&self, agent: &AgentInfo) -> bool {
        if self.candidates.contains(&agent.id) {
            return true;
        }
        if let Some(slug) = &agent.slug {
            if self.candidates.contains(slug) {
                return true;
            }
        }
        if let Some(name) = &agent.name {
            if self.candidates.contains(name) {
                return true;
            }
        }
        if let Some(session_id) = &agent.session_id {
            if self.candidates.contains(session_id) {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_uses_session_id_when_unregistered() {
        let info = resolve_agent(
            None,
            Some("unregistered-session-xyz-99999"),
            Some("/tmp/session.jsonl"),
            Some("/tmp/project"),
        );
        assert_eq!(info.id, "unregistered-session-xyz-99999");
        assert_eq!(
            info.session_id.as_deref(),
            Some("unregistered-session-xyz-99999")
        );
        assert_eq!(info.session_file.as_deref(), Some("/tmp/session.jsonl"));
        assert_eq!(info.cwd.as_deref(), Some("/tmp/project"));
    }

    #[test]
    fn agent_matcher_matches_id_slug_name_and_session() {
        let info = AgentInfo {
            id: "peziza-humber-lighthouse".to_string(),
            session_id: Some("sess-42".to_string()),
            name: Some("Peziza Humber of Lighthouse".to_string()),
            slug: Some("peziza-humber-lighthouse".to_string()),
            session_file: None,
            cwd: None,
        };
        assert!(AgentMatcher::from_query("peziza-humber-lighthouse").matches(&info));
        assert!(AgentMatcher::from_query("sess-42").matches(&info));
        assert!(AgentMatcher::from_query("Peziza Humber of Lighthouse").matches(&info));
        assert!(!AgentMatcher::from_query("other-agent").matches(&info));
    }
}
