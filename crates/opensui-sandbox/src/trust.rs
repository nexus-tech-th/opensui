use opensui_protocol::SandboxTier;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Explicit repository trust state. Trust is a security decision with provenance;
/// it is never inferred merely because a repository exists locally.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoTrustState {
    OwnerVerified,
    OrgManaged,
    UnverifiedPublic,
    HostileOrUnknown,
    Quarantined,
}

impl RepoTrustState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::OwnerVerified => "owner_verified",
            Self::OrgManaged => "org_managed",
            Self::UnverifiedPublic => "unverified_public",
            Self::HostileOrUnknown => "hostile_or_unknown",
            Self::Quarantined => "quarantined",
        }
    }
}

/// Fail-closed sandbox availability decision. In particular, Tier 1/2/3 must
/// never silently degrade to Tier 0 merely because the safer runtime is missing.
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
pub enum SandboxUnavailable {
    #[error(
        "sandbox execution requires approval or must be blocked: trust={trust_state:?}, requested_tier={requested_tier:?}, required_tier={required_tier:?}, reason={reason}"
    )]
    RequireApprovalOrBlock {
        trust_state: RepoTrustState,
        requested_tier: SandboxTier,
        required_tier: SandboxTier,
        reason: String,
    },
}

/// Runtime availability matrix supplied by honest capability probing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TierAvailability {
    pub tier0_local: bool,
    pub tier1_os_sandbox: bool,
    pub tier2_rootless_container: bool,
    pub tier3_microvm: bool,
}

impl TierAvailability {
    pub fn all() -> Self {
        Self {
            tier0_local: true,
            tier1_os_sandbox: true,
            tier2_rootless_container: true,
            tier3_microvm: true,
        }
    }

    pub fn local_only() -> Self {
        Self {
            tier0_local: true,
            tier1_os_sandbox: false,
            tier2_rootless_container: false,
            tier3_microvm: false,
        }
    }

    pub fn is_available(&self, tier: SandboxTier) -> bool {
        match tier {
            SandboxTier::Tier0LocalTrusted => self.tier0_local,
            SandboxTier::Tier1OsSandbox => self.tier1_os_sandbox,
            SandboxTier::Tier2RootlessContainer => self.tier2_rootless_container,
            SandboxTier::Tier3MicroVm => self.tier3_microvm,
        }
    }
}

/// Deterministic trusted-repository policy resolver.
pub struct TrustedRepositoryPolicy;

impl TrustedRepositoryPolicy {
    /// Minimum tier required by repository trust. Quarantined repositories do not
    /// have an executable tier: they require owner/security review before any run.
    pub fn minimum_sandbox_tier(
        trust_state: RepoTrustState,
    ) -> Result<SandboxTier, SandboxUnavailable> {
        match trust_state {
            RepoTrustState::OwnerVerified => Ok(SandboxTier::Tier0LocalTrusted),
            RepoTrustState::OrgManaged => Ok(SandboxTier::Tier1OsSandbox),
            RepoTrustState::UnverifiedPublic => Ok(SandboxTier::Tier2RootlessContainer),
            RepoTrustState::HostileOrUnknown => Ok(SandboxTier::Tier3MicroVm),
            RepoTrustState::Quarantined => Err(SandboxUnavailable::RequireApprovalOrBlock {
                trust_state,
                requested_tier: SandboxTier::Tier3MicroVm,
                required_tier: SandboxTier::Tier3MicroVm,
                reason:
                    "repository is quarantined; execution is blocked until owner or security review"
                        .to_string(),
            }),
        }
    }

    /// Resolve the exact tier that may execute. Raising a tier above the caller's
    /// request to satisfy trust policy is allowed; lowering below the required
    /// tier or falling back to Tier 0 because isolation is unavailable is not.
    pub fn resolve_execution_tier(
        trust_state: RepoTrustState,
        requested_tier: SandboxTier,
        availability: TierAvailability,
    ) -> Result<SandboxTier, SandboxUnavailable> {
        let minimum = Self::minimum_sandbox_tier(trust_state)?;
        let required_tier = requested_tier.max(minimum);

        if !availability.is_available(required_tier) {
            return Err(SandboxUnavailable::RequireApprovalOrBlock {
                trust_state,
                requested_tier,
                required_tier,
                reason: format!(
                    "required sandbox runtime {:?} is unavailable; refusing silent fallback to weaker isolation",
                    required_tier
                ),
            });
        }

        Ok(required_tier)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_states_map_to_deterministic_minimum_tiers() {
        assert_eq!(
            TrustedRepositoryPolicy::minimum_sandbox_tier(RepoTrustState::OwnerVerified).unwrap(),
            SandboxTier::Tier0LocalTrusted
        );
        assert_eq!(
            TrustedRepositoryPolicy::minimum_sandbox_tier(RepoTrustState::OrgManaged).unwrap(),
            SandboxTier::Tier1OsSandbox
        );
        assert_eq!(
            TrustedRepositoryPolicy::minimum_sandbox_tier(RepoTrustState::UnverifiedPublic)
                .unwrap(),
            SandboxTier::Tier2RootlessContainer
        );
        assert_eq!(
            TrustedRepositoryPolicy::minimum_sandbox_tier(RepoTrustState::HostileOrUnknown)
                .unwrap(),
            SandboxTier::Tier3MicroVm
        );
        assert!(
            TrustedRepositoryPolicy::minimum_sandbox_tier(RepoTrustState::Quarantined).is_err()
        );
    }

    #[test]
    fn requested_tier_is_raised_but_never_lowered() {
        let resolved = TrustedRepositoryPolicy::resolve_execution_tier(
            RepoTrustState::UnverifiedPublic,
            SandboxTier::Tier0LocalTrusted,
            TierAvailability::all(),
        )
        .unwrap();
        assert_eq!(resolved, SandboxTier::Tier2RootlessContainer);
    }

    #[test]
    fn unavailable_isolation_fails_closed_instead_of_falling_back_to_tier0() {
        let err = TrustedRepositoryPolicy::resolve_execution_tier(
            RepoTrustState::OrgManaged,
            SandboxTier::Tier1OsSandbox,
            TierAvailability::local_only(),
        )
        .unwrap_err();

        match err {
            SandboxUnavailable::RequireApprovalOrBlock {
                required_tier,
                reason,
                ..
            } => {
                assert_eq!(required_tier, SandboxTier::Tier1OsSandbox);
                assert!(reason.contains("refusing silent fallback"));
            }
        }
    }
}
