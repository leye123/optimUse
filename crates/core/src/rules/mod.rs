//! Pure process rule matching, safety validation, conflict detection, and Watchdog evaluation.

pub mod watchdog;

use optimizer_common::{OptimizerError, Result};

use crate::models::{MatchingMode, ProcessInfo, ProcessRule, RuleConflict};

/// Validates that a rule definition is safe and well-formed before persistence or activation.
pub fn validate_rule(rule: &ProcessRule) -> Result<()> {
    if rule.rule_name.trim().is_empty() {
        return Err(OptimizerError::InvalidArgument(
            "Rule name must not be empty".to_string(),
        ));
    }

    if rule.process_name.trim().is_empty()
        && rule
            .executable_path
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
    {
        return Err(OptimizerError::InvalidArgument(
            "Rule must specify a process name or executable path".to_string(),
        ));
    }

    // Reject overly broad wildcard patterns that would match large swaths of processes.
    if rule.matching_mode == MatchingMode::Wildcard {
        let pattern = rule.process_name.trim().to_ascii_lowercase();
        let non_wild_chars = pattern.chars().filter(|&c| c != '*' && c != '?').count();
        if pattern == "*"
            || pattern == "*.*"
            || pattern == "*.exe"
            || non_wild_chars < 3
        {
            return Err(OptimizerError::InvalidArgument(format!(
                "Wildcard pattern '{}' is too broad; at least 3 concrete characters are required",
                rule.process_name
            )));
        }
    }

    if rule.matching_mode == MatchingMode::FullPath {
        let path = rule.executable_path.as_deref().unwrap_or("").trim();
        if path.is_empty() {
            return Err(OptimizerError::InvalidArgument(
                "FullPath matching mode requires an executable_path".to_string(),
            ));
        }
    }

    if rule.matching_mode == MatchingMode::ParentChild {
        let parent = rule.parent_process_name.as_deref().unwrap_or("").trim();
        if parent.is_empty() {
            return Err(OptimizerError::InvalidArgument(
                "ParentChild matching mode requires a parent_process_name".to_string(),
            ));
        }
    }

    // RealTime priority is disallowed in automatic rules (Section 4.1).
    if let Some(p) = rule.priority
        && p.is_dangerous() {
            return Err(OptimizerError::InvalidArgument(
                "RealTime priority is prohibited in automated rules to prevent system lockups"
                    .to_string(),
            ));
        }

    // Block automated rules targeting protected Windows critical/security processes.
    if optimizer_common::is_protected_process_name(&rule.process_name) {
        return Err(OptimizerError::ProtectedProcess {
            name: rule.process_name.clone(),
            reason: "Automated rules cannot target protected Windows system or security processes"
                .to_string(),
        });
    }

    Ok(())
}

/// Checks whether a single rule matches the given process (and optional resolved parent name).
pub fn matches_rule(
    rule: &ProcessRule,
    process: &ProcessInfo,
    parent_name: Option<&str>,
) -> bool {
    if !rule.enabled || process.is_protected || process.is_critical {
        return false;
    }

    match rule.matching_mode {
        MatchingMode::ExactName => process
            .name
            .eq_ignore_ascii_case(rule.process_name.trim()),
        MatchingMode::FullPath => {
            let Some(rule_path) = rule.executable_path.as_deref() else {
                return false;
            };
            let Some(proc_path) = process.exe_path.as_deref() else {
                return false;
            };
            normalize_win_path(proc_path) == normalize_win_path(rule_path)
        }
        MatchingMode::Wildcard => {
            let pattern = rule.process_name.trim();
            if pattern.is_empty() {
                return false;
            }
            if pattern.contains('\\') || pattern.contains('/') {
                process
                    .exe_path
                    .as_deref()
                    .map(|p| glob_match_ci(&normalize_win_path(pattern), &normalize_win_path(p)))
                    .unwrap_or(false)
            } else {
                glob_match_ci(pattern, &process.name)
            }
        }
        MatchingMode::ParentChild => {
            let name_match = process
                .name
                .eq_ignore_ascii_case(rule.process_name.trim());
            let parent_match = match (rule.parent_process_name.as_deref(), parent_name) {
                (Some(expected), Some(actual)) => actual.eq_ignore_ascii_case(expected.trim()),
                _ => false,
            };
            name_match && parent_match
        }
    }
}

/// Specificity weight so more precise rules (FullPath > ParentChild > ExactName > Wildcard)
/// take precedence deterministically.
pub fn matching_specificity(mode: MatchingMode) -> u8 {
    match mode {
        MatchingMode::FullPath => 4,
        MatchingMode::ParentChild => 3,
        MatchingMode::ExactName => 2,
        MatchingMode::Wildcard => 1,
    }
}

/// Finds all enabled rules matching `process`, sorted by descending specificity and creation time.
pub fn find_matching_rules<'a>(
    rules: &'a [ProcessRule],
    process: &ProcessInfo,
    parent_name: Option<&str>,
) -> Vec<&'a ProcessRule> {
    let mut matched: Vec<&ProcessRule> = rules
        .iter()
        .filter(|r| matches_rule(r, process, parent_name))
        .collect();

    matched.sort_by(|a, b| {
        matching_specificity(b.matching_mode)
            .cmp(&matching_specificity(a.matching_mode))
            .then_with(|| a.created_at.cmp(&b.created_at))
    });
    matched
}

/// Detects conflicting enabled rules that target the same process with different priorities or CPU Sets.
pub fn detect_rule_conflicts(rules: &[ProcessRule]) -> Vec<RuleConflict> {
    let mut conflicts = Vec::new();
    let enabled: Vec<&ProcessRule> = rules.iter().filter(|r| r.enabled).collect();

    for i in 0..enabled.len() {
        for j in (i + 1)..enabled.len() {
            let a = enabled[i];
            let b = enabled[j];

            if !rules_potentially_overlap(a, b) {
                continue;
            }

            let mut reasons = Vec::new();
            if let (Some(pa), Some(pb)) = (a.priority, b.priority)
                && pa != pb {
                    reasons.push(format!(
                        "conflicting priorities ({} vs {})",
                        pa.as_str(),
                        pb.as_str()
                    ));
                }
            if let (Some(ca), Some(cb)) = (&a.cpu_sets, &b.cpu_sets)
                && ca != cb {
                    reasons.push("conflicting CPU Sets assignments".to_string());
                }
            if let (Some(ea), Some(eb)) = (a.efficiency_mode, b.efficiency_mode)
                && ea != eb
            {
                reasons.push("conflicting EcoQoS efficiency mode settings".to_string());
            }

            if !reasons.is_empty() {
                conflicts.push(RuleConflict {
                    rule_a_id: a.rule_id.clone(),
                    rule_a_name: a.rule_name.clone(),
                    rule_b_id: b.rule_id.clone(),
                    rule_b_name: b.rule_name.clone(),
                    reason: reasons.join("; "),
                });
            }
        }
    }

    conflicts
}

fn rules_potentially_overlap(a: &ProcessRule, b: &ProcessRule) -> bool {
    match (a.matching_mode, b.matching_mode) {
        (MatchingMode::ExactName, MatchingMode::ExactName) => {
            a.process_name.eq_ignore_ascii_case(&b.process_name)
        }
        (MatchingMode::FullPath, MatchingMode::FullPath) => {
            match (&a.executable_path, &b.executable_path) {
                (Some(pa), Some(pb)) => normalize_win_path(pa) == normalize_win_path(pb),
                _ => false,
            }
        }
        (MatchingMode::FullPath, MatchingMode::ExactName)
        | (MatchingMode::ExactName, MatchingMode::FullPath) => {
            let (full, exact) = if a.matching_mode == MatchingMode::FullPath {
                (a, b)
            } else {
                (b, a)
            };
            full.executable_path
                .as_deref()
                .and_then(|p| p.rsplit(['\\', '/']).next())
                .map(|file| file.eq_ignore_ascii_case(&exact.process_name))
                .unwrap_or(false)
        }
        (MatchingMode::Wildcard, _) => {
            glob_match_ci(&a.process_name, &b.process_name)
        }
        (_, MatchingMode::Wildcard) => {
            glob_match_ci(&b.process_name, &a.process_name)
        }
        (MatchingMode::ParentChild, MatchingMode::ParentChild) => {
            a.process_name.eq_ignore_ascii_case(&b.process_name)
                && a.parent_process_name
                    .as_deref()
                    .unwrap_or("")
                    .eq_ignore_ascii_case(b.parent_process_name.as_deref().unwrap_or(""))
        }
        (MatchingMode::ParentChild, MatchingMode::ExactName)
        | (MatchingMode::ExactName, MatchingMode::ParentChild) => {
            a.process_name.eq_ignore_ascii_case(&b.process_name)
        }
        (MatchingMode::ParentChild, MatchingMode::FullPath)
        | (MatchingMode::FullPath, MatchingMode::ParentChild) => {
            a.process_name.eq_ignore_ascii_case(&b.process_name)
        }
    }
}

fn normalize_win_path(path: &str) -> String {
    path.trim().replace('/', "\\").to_ascii_lowercase()
}

/// Case-insensitive glob matcher supporting `*` and `?` in O(N*M) without regex backtracking bombs.
pub fn glob_match_ci(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let t: Vec<char> = text.to_ascii_lowercase().chars().collect();

    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx: usize = 0;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(s) = star_idx {
            pi = s + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }

    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{PriorityClass, ProcessIdentity, ProcessStatus};

    fn sample_process(name: &str, exe: &str) -> ProcessInfo {
        ProcessInfo {
            identity: ProcessIdentity::new(1234, 999999),
            pid: 1234,
            parent_pid: 100,
            name: name.to_string(),
            exe_path: Some(exe.to_string()),
            start_time_unix_ms: Some(1_700_000_000_000),
            cpu_usage_normalized_pct: 12.5,
            cpu_usage_single_core_pct: 100.0,
            working_set_bytes: 128 * 1024 * 1024,
            peak_working_set_bytes: 256 * 1024 * 1024,
            private_bytes: 100 * 1024 * 1024,
            pagefile_usage_bytes: 100 * 1024 * 1024,
            thread_count: 8,
            handle_count: 240,
            priority: Some(PriorityClass::Normal),
            efficiency_mode: Some(false),
            cpu_sets: vec![],
            affinity_mask: Some(0xFF),
            username: Some("USER".into()),
            user_sid: Some("S-1-5-21-1000-1001".into()),
            session_id: Some(1),
            is_elevated: Some(false),
            is_critical: false,
            is_protected: false,
            access_limited: false,
            status: ProcessStatus::Running,
            managed_by_rule: None,
            throttled_by_scheduler: false,
        }
    }

    #[test]
    fn exact_fullpath_wildcard_and_parent_child_matching() {
        let proc = sample_process("blender.exe", "C:\\Program Files\\Blender\\blender.exe");

        let mut exact = ProcessRule::new("Exact Blender", "BLENDER.EXE");
        exact.matching_mode = MatchingMode::ExactName;
        assert!(matches_rule(&exact, &proc, Some("explorer.exe")));

        let mut full = ProcessRule::new("Full Blender", "blender.exe");
        full.matching_mode = MatchingMode::FullPath;
        full.executable_path = Some("c:/program files/blender/blender.exe".into());
        assert!(matches_rule(&full, &proc, None));

        let mut wild = ProcessRule::new("Wildcard Blender", "blend*.exe");
        wild.matching_mode = MatchingMode::Wildcard;
        assert!(matches_rule(&wild, &proc, None));

        let mut pc = ProcessRule::new("Child Blender", "blender.exe");
        pc.matching_mode = MatchingMode::ParentChild;
        pc.parent_process_name = Some("launcher.exe".into());
        assert!(!matches_rule(&pc, &proc, Some("explorer.exe")));
        assert!(matches_rule(&pc, &proc, Some("LAUNCHER.EXE")));

        let all = vec![wild.clone(), exact.clone(), full.clone()];
        let matched = find_matching_rules(&all, &proc, None);
        assert_eq!(matched.len(), 3);
        assert_eq!(matched[0].matching_mode, MatchingMode::FullPath);
        assert_eq!(matched[1].matching_mode, MatchingMode::ExactName);
        assert_eq!(matched[2].matching_mode, MatchingMode::Wildcard);
    }

    #[test]
    fn rejects_broad_wildcards_realtime_and_protected_processes() {
        let mut broad = ProcessRule::new("Bad Wild", "*.exe");
        broad.matching_mode = MatchingMode::Wildcard;
        assert!(validate_rule(&broad).is_err());

        let mut rt = ProcessRule::new("Bad RT", "ffmpeg.exe");
        rt.priority = Some(PriorityClass::RealTime);
        assert!(validate_rule(&rt).is_err());

        let lsass = ProcessRule::new("Bad Lsass", "lsass.exe");
        assert!(validate_rule(&lsass).is_err());
    }

    #[test]
    fn detects_conflicting_rules() {
        let mut r1 = ProcessRule::new("Rule 1", "ffmpeg.exe");
        r1.priority = Some(PriorityClass::BelowNormal);
        let mut r2 = ProcessRule::new("Rule 2", "ffmpeg.exe");
        r2.priority = Some(PriorityClass::High);

        let conflicts = detect_rule_conflicts(&[r1, r2]);
        assert_eq!(conflicts.len(), 1);
        assert!(conflicts[0].reason.contains("conflicting priorities"));
    }
}
