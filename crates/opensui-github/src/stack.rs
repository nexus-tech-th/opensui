use std::collections::{HashMap, HashSet};

use opensui_forge::{ForgeError, ForgeResult};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestBranchLink {
    pub pull_request_id: String,
    pub number: u64,
    pub head_branch: String,
    pub base_branch: String,
    pub head_sha: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DerivedStackLayer {
    pub position: u32,
    pub size: u32,
    pub pull_request: PullRequestBranchLink,
    pub base_layer_pull_request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DerivedStack {
    pub stack_key: String,
    pub stack_kind: String,
    /// Bottom-to-top order. Position is 1-based.
    pub layers: Vec<DerivedStackLayer>,
}

/// Derive bottom-to-top PR chains from base/head branch relationships. This catches common
/// "branch off feature branch" stacks even when the host has no native stack API.
pub fn derive_stacked_prs(
    pull_requests: &[PullRequestBranchLink],
    trunk_branches: &[String],
) -> ForgeResult<Vec<DerivedStack>> {
    let mut by_head: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, pr) in pull_requests.iter().enumerate() {
        by_head
            .entry(pr.head_branch.as_str())
            .or_default()
            .push(index);
    }

    let mut parent: HashMap<usize, usize> = HashMap::new();
    for (index, pr) in pull_requests.iter().enumerate() {
        if trunk_branches.iter().any(|trunk| trunk == &pr.base_branch) {
            continue;
        }
        if let Some(candidates) = by_head.get(pr.base_branch.as_str()) {
            let mut in_set = candidates
                .iter()
                .copied()
                .filter(|candidate| *candidate != index);
            if let Some(found) = in_set.next() {
                if in_set.next().is_some() {
                    return Err(ForgeError::InvalidInput(format!(
                        "ambiguous derived stack parent for branch `{}`",
                        pr.base_branch
                    )));
                }
                parent.insert(index, found);
            }
        }
    }

    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    for (child, root) in &parent {
        children.entry(*root).or_default().push(*child);
    }
    for child_list in children.values_mut() {
        child_list.sort_by_key(|index| pull_requests[*index].number);
        if child_list.len() > 1 {
            return Err(ForgeError::InvalidInput(
                "ambiguous derived stack fan-out; refusing unsafe cascade".into(),
            ));
        }
    }

    let mut roots: Vec<usize> = pull_requests
        .iter()
        .enumerate()
        .filter_map(|(index, _)| (!parent.contains_key(&index)).then_some(index))
        .collect();
    roots.sort_by_key(|index| pull_requests[*index].number);
    if roots.is_empty() && !pull_requests.is_empty() {
        return Err(ForgeError::InvalidInput(
            "cycle detected in derived pull request stack".into(),
        ));
    }

    let mut stacks = Vec::new();
    let mut globally_visited = HashSet::new();
    for root in roots {
        if globally_visited.contains(&root) {
            continue;
        }
        let mut chain = Vec::new();
        let mut cursor = Some(root);
        let mut local_seen = HashSet::new();
        while let Some(index) = cursor {
            if !local_seen.insert(index) {
                return Err(ForgeError::InvalidInput(
                    "cycle detected while walking derived pull request stack".into(),
                ));
            }
            globally_visited.insert(index);
            chain.push(index);
            cursor = children
                .get(&index)
                .and_then(|child| child.first())
                .copied();
        }
        if chain.len() < 2 {
            continue;
        }
        let size = chain.len() as u32;
        let bottom = &pull_requests[chain[0]];
        let top = &pull_requests[chain[chain.len() - 1]];
        let stack_key = format!("derived:{}:{}", bottom.base_branch, top.head_branch);
        let layers = chain
            .iter()
            .enumerate()
            .map(|(offset, index)| DerivedStackLayer {
                position: (offset + 1) as u32,
                size,
                pull_request: pull_requests[*index].clone(),
                base_layer_pull_request_id: (offset > 0)
                    .then(|| pull_requests[chain[offset - 1]].pull_request_id.clone()),
            })
            .collect();
        stacks.push(DerivedStack {
            stack_key,
            stack_kind: "derived".into(),
            layers,
        });
    }
    Ok(stacks)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackMutationPlan {
    pub stack_key: String,
    /// Bottom-to-top expected heads pinned before any mutation is allowed.
    pub expected_heads: Vec<(String, String)>,
}

pub fn validate_expected_stack_heads(
    stack: &DerivedStack,
    expected_heads: &[String],
) -> ForgeResult<StackMutationPlan> {
    if expected_heads.len() != stack.layers.len() {
        return Err(ForgeError::InvalidInput(format!(
            "expected {} stack heads but got {}",
            stack.layers.len(),
            expected_heads.len()
        )));
    }
    let mut pinned = Vec::new();
    for (layer, expected) in stack.layers.iter().zip(expected_heads.iter()) {
        if layer.pull_request.head_sha != *expected {
            return Err(ForgeError::HeadMismatch {
                expected: expected.clone(),
                actual: format!(
                    "{} at layer {}",
                    layer.pull_request.head_sha, layer.position
                ),
            });
        }
        pinned.push((layer.pull_request.pull_request_id.clone(), expected.clone()));
    }
    Ok(StackMutationPlan {
        stack_key: stack.stack_key.clone(),
        expected_heads: pinned,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialStackFailureReport {
    pub completed_layers: Vec<u32>,
    pub failed_layer: u32,
    pub remaining_layers: Vec<u32>,
    pub message: String,
}

/// Exact partial completion accounting used after a cascade failure. Callers must surface
/// this rather than blindly retrying, because later layers may depend on rewritten parents.
pub fn partial_stack_failure_report(
    stack: &DerivedStack,
    failed_layer: u32,
    error_summary: &str,
) -> ForgeResult<PartialStackFailureReport> {
    if failed_layer == 0 || failed_layer as usize > stack.layers.len() {
        return Err(ForgeError::InvalidInput(
            "failed layer is outside the stack".into(),
        ));
    }
    Ok(PartialStackFailureReport {
        completed_layers: stack
            .layers
            .iter()
            .filter(|layer| layer.position < failed_layer)
            .map(|layer| layer.position)
            .collect(),
        failed_layer,
        remaining_layers: stack
            .layers
            .iter()
            .filter(|layer| layer.position > failed_layer)
            .map(|layer| layer.position)
            .collect(),
        message: error_summary.chars().take(300).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(id: &str, number: u64, base: &str, head: &str, sha: &str) -> PullRequestBranchLink {
        PullRequestBranchLink {
            pull_request_id: id.into(),
            number,
            head_branch: head.into(),
            base_branch: base.into(),
            head_sha: sha.into(),
        }
    }

    #[test]
    fn derives_bottom_to_top_branch_chain() {
        let stacks = derive_stacked_prs(
            &[
                pr("pr-top", 3, "feature-middle", "feature-top", "sha3"),
                pr("pr-bottom", 1, "main", "feature-bottom", "sha1"),
                pr("pr-middle", 2, "feature-bottom", "feature-middle", "sha2"),
            ],
            &["main".to_string()],
        )
        .unwrap();
        assert_eq!(stacks.len(), 1);
        let ids: Vec<_> = stacks[0]
            .layers
            .iter()
            .map(|layer| layer.pull_request.pull_request_id.as_str())
            .collect();
        assert_eq!(ids, vec!["pr-bottom", "pr-middle", "pr-top"]);
        assert_eq!(stacks[0].layers[0].position, 1);
        assert_eq!(stacks[0].layers[2].position, 3);
    }

    #[test]
    fn expected_head_mismatch_aborts_before_mutation_plan() {
        let stacks = derive_stacked_prs(
            &[
                pr("pr-bottom", 1, "main", "feature-bottom", "sha1"),
                pr("pr-top", 2, "feature-bottom", "feature-top", "sha2"),
            ],
            &["main".to_string()],
        )
        .unwrap();
        let err = validate_expected_stack_heads(&stacks[0], &["sha1".into(), "moved".into()])
            .unwrap_err();
        assert!(matches!(err, ForgeError::HeadMismatch { .. }));
    }

    #[test]
    fn partial_failure_reports_completed_failed_and_remaining_layers_exactly() {
        let stacks = derive_stacked_prs(
            &[
                pr("pr-bottom", 1, "main", "feature-bottom", "sha1"),
                pr("pr-middle", 2, "feature-bottom", "feature-middle", "sha2"),
                pr("pr-top", 3, "feature-middle", "feature-top", "sha3"),
            ],
            &["main".to_string()],
        )
        .unwrap();
        let report = partial_stack_failure_report(&stacks[0], 2, "push rejected").unwrap();
        assert_eq!(report.completed_layers, vec![1]);
        assert_eq!(report.failed_layer, 2);
        assert_eq!(report.remaining_layers, vec![3]);
    }
}
