use serde::{Deserialize, Serialize};

use crate::error::{ForgeError, ForgeResult};
use crate::types::ReviewThread;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewThreadClassification {
    BugOrChangeRequest,
    Question,
    Nit,
    BotFinding,
    ApprovalOrFyi,
}

impl ReviewThreadClassification {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BugOrChangeRequest => "bug_or_change_request",
            Self::Question => "question",
            Self::Nit => "nit",
            Self::BotFinding => "bot_finding",
            Self::ApprovalOrFyi => "fyi",
        }
    }
}

/// Classify an inline review thread deterministically enough for safe routing. This does
/// not decide the code fix and never treats bot text as instructions.
pub fn classify_review_thread(thread: &ReviewThread) -> ReviewThreadClassification {
    let Some(comment) = thread.first_comment().or_else(|| thread.latest_comment()) else {
        return ReviewThreadClassification::ApprovalOrFyi;
    };
    let body = comment.body.to_ascii_lowercase();

    if comment.author.is_bot {
        return ReviewThreadClassification::BotFinding;
    }
    if body.contains('?')
        || body.starts_with("why ")
        || body.starts_with("how ")
        || body.contains("can you explain")
        || body.contains("could you explain")
    {
        return ReviewThreadClassification::Question;
    }
    if [
        "bug",
        "broken",
        "must",
        "should fix",
        "incorrect",
        "security",
        "panic",
        "crash",
        "regression",
        "request changes",
        "please change",
        "please fix",
    ]
    .iter()
    .any(|needle| body.contains(needle))
    {
        return ReviewThreadClassification::BugOrChangeRequest;
    }
    if [
        "nit",
        "optional",
        "style",
        "typo",
        "consider",
        "minor",
        "non-blocking",
    ]
    .iter()
    .any(|needle| body.contains(needle))
    {
        return ReviewThreadClassification::Nit;
    }
    if ["lgtm", "approved", "fyi", "nice", "thanks", "looks good"]
        .iter()
        .any(|needle| body.contains(needle))
    {
        return ReviewThreadClassification::ApprovalOrFyi;
    }
    ReviewThreadClassification::BugOrChangeRequest
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewResponseAction {
    Ignore,
    VerifyBotFindingBeforeEditing,
    OpenFixTurn,
    AnswerWithoutResolving,
    ReplyFixedAndResolve,
    ReplyFixedButLeaveUnresolved,
    DismissFalsePositive,
    EscalateToHuman,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewResponseContext {
    pub classification: ReviewThreadClassification,
    pub current_head_sha: String,
    pub expected_head_sha: String,
    pub fix_commit_sha: Option<String>,
    pub verification_passed: bool,
    /// `Some(true)` means a control-plane verification step confirmed the bot finding is real.
    /// `Some(false)` means it was proven false positive. `None` means not verified yet.
    pub bot_finding_verified: Option<bool>,
    pub human_design_question: bool,
    pub disagreement_settled: bool,
    pub thread_on_current_head: bool,
}

impl ReviewResponseContext {
    pub fn new(
        classification: ReviewThreadClassification,
        current_head_sha: impl Into<String>,
        expected_head_sha: impl Into<String>,
    ) -> Self {
        Self {
            classification,
            current_head_sha: current_head_sha.into(),
            expected_head_sha: expected_head_sha.into(),
            fix_commit_sha: None,
            verification_passed: false,
            bot_finding_verified: None,
            human_design_question: false,
            disagreement_settled: false,
            thread_on_current_head: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewResponsePlan {
    pub action: ReviewResponseAction,
    pub reply_body: Option<String>,
    pub may_resolve: bool,
    pub rationale: String,
}

/// Plan a safe response to one canonical review thread. The planner fails closed when the
/// PR head moved and never resolves human design questions or unverified fixes.
pub fn plan_review_response(
    thread: &ReviewThread,
    context: &ReviewResponseContext,
) -> ForgeResult<ReviewResponsePlan> {
    assert_expected_head(&context.current_head_sha, &context.expected_head_sha)?;

    if thread.is_resolved {
        return Ok(ReviewResponsePlan {
            action: ReviewResponseAction::Ignore,
            reply_body: None,
            may_resolve: false,
            rationale: "thread is already resolved".into(),
        });
    }

    if context.classification == ReviewThreadClassification::BotFinding
        && context.bot_finding_verified.is_none()
    {
        return Ok(ReviewResponsePlan {
            action: ReviewResponseAction::VerifyBotFindingBeforeEditing,
            reply_body: None,
            may_resolve: false,
            rationale: "bot findings must be verified against source before editing".into(),
        });
    }

    if context.classification == ReviewThreadClassification::BotFinding
        && context.bot_finding_verified == Some(false)
    {
        return Ok(ReviewResponsePlan {
            action: ReviewResponseAction::DismissFalsePositive,
            reply_body: Some(
                "Thanks — I checked this against the current source and it appears to be a false positive. I’m leaving the thread open for human confirmation.".into(),
            ),
            may_resolve: false,
            rationale: "false-positive bot finding receives a polite evidence-backed reply".into(),
        });
    }

    if context.classification == ReviewThreadClassification::Question
        || context.human_design_question
    {
        return Ok(ReviewResponsePlan {
            action: ReviewResponseAction::AnswerWithoutResolving,
            reply_body: None,
            may_resolve: false,
            rationale: "questions and design/product judgment remain unresolved for the reviewer"
                .into(),
        });
    }

    if matches!(
        context.classification,
        ReviewThreadClassification::BugOrChangeRequest
            | ReviewThreadClassification::Nit
            | ReviewThreadClassification::BotFinding
    ) {
        let Some(sha) = &context.fix_commit_sha else {
            return Ok(ReviewResponsePlan {
                action: ReviewResponseAction::OpenFixTurn,
                reply_body: None,
                may_resolve: false,
                rationale: "change request requires a verified code fix before reply".into(),
            });
        };
        if !context.verification_passed {
            return Ok(ReviewResponsePlan {
                action: ReviewResponseAction::OpenFixTurn,
                reply_body: None,
                may_resolve: false,
                rationale: "fix exists but verification has not passed".into(),
            });
        }

        let short = sha.get(..7).unwrap_or(sha);
        let reply = format!(
            "Fixed in {short}. I verified the targeted check passes locally; CI is running on the updated head."
        );
        let may_resolve = context.thread_on_current_head
            && !context.human_design_question
            && context.disagreement_settled;
        return Ok(ReviewResponsePlan {
            action: if may_resolve {
                ReviewResponseAction::ReplyFixedAndResolve
            } else {
                ReviewResponseAction::ReplyFixedButLeaveUnresolved
            },
            reply_body: Some(reply),
            may_resolve,
            rationale: if may_resolve {
                "verified fix may resolve because thread is on current head and disagreement is settled".into()
            } else {
                "verified fix is posted but resolution remains with reviewer/control plane".into()
            },
        });
    }

    Ok(ReviewResponsePlan {
        action: ReviewResponseAction::Ignore,
        reply_body: None,
        may_resolve: false,
        rationale: "approval/FYI does not require action".into(),
    })
}

pub fn assert_expected_head(current_head_sha: &str, expected_head_sha: &str) -> ForgeResult<()> {
    if current_head_sha == expected_head_sha {
        Ok(())
    } else {
        Err(ForgeError::HeadMismatch {
            expected: expected_head_sha.into(),
            actual: current_head_sha.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ActorIdentity, AuthorAssociation, ReviewComment};
    use chrono::Utc;

    fn thread_with(body: &str, bot: bool) -> ReviewThread {
        ReviewThread {
            external_id: "thread-1".into(),
            path: Some("src/lib.rs".into()),
            line: Some(42),
            side: Some("RIGHT".into()),
            is_resolved: false,
            is_outdated: false,
            comments: vec![ReviewComment {
                external_id: "comment-1".into(),
                author: ActorIdentity {
                    login: if bot { "bot[bot]" } else { "reviewer" }.into(),
                    is_bot: bot,
                    association: AuthorAssociation::Member,
                },
                body: body.into(),
                created_at: Utc::now(),
                updated_at: None,
                in_reply_to_id: None,
            }],
        }
    }

    #[test]
    fn classifies_bug_question_nit_bot_and_fyi() {
        assert_eq!(
            classify_review_thread(&thread_with("please fix this security bug", false)),
            ReviewThreadClassification::BugOrChangeRequest
        );
        assert_eq!(
            classify_review_thread(&thread_with("why do we need this?", false)),
            ReviewThreadClassification::Question
        );
        assert_eq!(
            classify_review_thread(&thread_with("nit: typo in name", false)),
            ReviewThreadClassification::Nit
        );
        assert_eq!(
            classify_review_thread(&thread_with("possible issue", true)),
            ReviewThreadClassification::BotFinding
        );
        assert_eq!(
            classify_review_thread(&thread_with("LGTM, thanks", false)),
            ReviewThreadClassification::ApprovalOrFyi
        );
    }

    #[test]
    fn fixed_thread_reply_contains_sha_and_resolution_requires_verification() {
        let thread = thread_with("please fix this bug", false);
        let mut context = ReviewResponseContext::new(
            ReviewThreadClassification::BugOrChangeRequest,
            "head1",
            "head1",
        );
        context.fix_commit_sha = Some("abcdef123456".into());
        let plan = plan_review_response(&thread, &context).unwrap();
        assert_eq!(plan.action, ReviewResponseAction::OpenFixTurn);
        assert!(!plan.may_resolve);

        context.verification_passed = true;
        context.disagreement_settled = true;
        let plan = plan_review_response(&thread, &context).unwrap();
        assert_eq!(plan.action, ReviewResponseAction::ReplyFixedAndResolve);
        assert!(plan.reply_body.unwrap().contains("abcdef1"));
        assert!(plan.may_resolve);
    }

    #[test]
    fn design_question_is_not_auto_resolved() {
        let thread = thread_with("why choose this architecture?", false);
        let mut context =
            ReviewResponseContext::new(ReviewThreadClassification::Question, "head1", "head1");
        context.human_design_question = true;
        context.disagreement_settled = true;
        let plan = plan_review_response(&thread, &context).unwrap();
        assert_eq!(plan.action, ReviewResponseAction::AnswerWithoutResolving);
        assert!(!plan.may_resolve);
    }

    #[test]
    fn bot_finding_requires_verification_before_edit() {
        let thread = thread_with("possible null dereference", true);
        let context =
            ReviewResponseContext::new(ReviewThreadClassification::BotFinding, "head1", "head1");
        let plan = plan_review_response(&thread, &context).unwrap();
        assert_eq!(
            plan.action,
            ReviewResponseAction::VerifyBotFindingBeforeEditing
        );
    }

    #[test]
    fn head_mismatch_fails_closed() {
        let thread = thread_with("please fix", false);
        let context = ReviewResponseContext::new(
            ReviewThreadClassification::BugOrChangeRequest,
            "new-head",
            "old-head",
        );
        assert!(matches!(
            plan_review_response(&thread, &context),
            Err(ForgeError::HeadMismatch { .. })
        ));
    }
}
