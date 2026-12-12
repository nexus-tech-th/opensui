//! Verify the registered XML, including fields the singular COM Principal
//! property cannot represent. COM separately resolves names to SIDs and checks
//! the actual Exec action. Never echo XML in errors.
use anyhow::{bail, ensure, Context, Result};
use roxmltree::{Document, Node};
use std::collections::HashSet;
use uuid::Uuid;

const NS: &str = "http://schemas.microsoft.com/windows/2004/02/mit/task";

fn one<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Result<Node<'a, 'input>> {
    let mut matches = node.children().filter(|n| n.has_tag_name((NS, name)));
    let child = matches.next().context("missing task definition element")?;
    ensure!(
        matches.next().is_none(),
        "duplicate task definition element"
    );
    Ok(child)
}

// The scheduler can serialize a zero delay/limit in minutes or seconds.
fn zero_duration(value: &str) -> bool {
    matches!(
        value,
        "PT0S" | "PT0M" | "PT0H" | "P0D" | "PT0H0M0S" | "P0DT0H0M0S"
    )
}

fn parse(xml: &str) -> Result<Document<'_>> {
    Document::parse(xml).map_err(|_| anyhow::anyhow!("invalid registered task XML"))
}

fn verify_identity<'a, 'input>(root: Node<'a, 'input>) -> Result<Node<'a, 'input>> {
    ensure!(root.has_tag_name((NS, "Task")), "unexpected task schema");
    let principals = one(root, "Principals")?;
    let principal = one(principals, "Principal")?;
    ensure!(
        principals.children().filter(Node::is_element).count() == 1
            && principal.attribute("id") == Some("User")
            && one(root, "Actions")?.attribute("Context") == Some("User")
            && !principal.children().any(|n| matches!(
                n.tag_name().name(),
                "GroupId" | "RequiredPrivileges"
            ) || n.has_tag_name((NS, "ProcessTokenSidType"))
                && n.text() != Some("None")),
        "unexpected task principal or action context"
    );

    let triggers = one(root, "Triggers")?;
    ensure!(
        triggers.children().filter(Node::is_element).count() == 1,
        "unexpected task triggers"
    );
    one(triggers, "LogonTrigger")
}

// Bind an install attempt to the scheduler's own read-back. Only the task's
// Enabled flag may change during activation. Never compare the submitted XML
// with Windows' serialization, which can contain normalized values and defaults.
pub(super) fn registration_body(xml: &str, attempt: Uuid, enabled: bool) -> Result<String> {
    let doc = parse(xml)?;
    let root = doc.root_element();
    verify_identity(root)?;
    let marker = one(one(root, "RegistrationInfo")?, "Documentation")?;
    ensure!(
        marker.children().count() == 1 && marker.text() == Some(attempt.to_string().as_str()),
        "unexpected task registration marker"
    );
    let settings = one(root, "Settings")?;
    if enabled && !settings.children().any(|n| n.has_tag_name((NS, "Enabled"))) {
        return Ok(xml.to_owned()); // enabled by default
    }
    let field = one(settings, "Enabled")?;
    ensure!(
        field.attributes().next().is_none()
            && field.children().count() == 1
            && matches!(
                (enabled, field.text()),
                (true, Some("true" | "1")) | (false, Some("false" | "0"))
            ),
        "unexpected logon task setting (Enabled)"
    );
    let range = field.range();
    Ok(format!(
        "{}{}",
        xml[..range.start].trim_end(),
        &xml[range.end..]
    ))
}

pub(super) fn verify(xml: &str) -> Result<()> {
    let doc = parse(xml)?;
    let root = doc.root_element();
    let logon = verify_identity(root)?;
    // The scheduler has separate task and trigger limits. An omitted limit
    // can default to 72 hours, so explicitly require unlimited in both.
    let settings = one(root, "Settings")?;
    for (node, scope) in [(logon, "trigger"), (settings, "task")] {
        ensure!(
            one(node, "ExecutionTimeLimit")
                .is_ok_and(|limit| limit.text().is_some_and(zero_duration)),
            "unexpected logon {scope} ExecutionTimeLimit"
        );
    }
    for child in logon.children().filter(Node::is_element) {
        let text = child.text().unwrap_or_default();
        let allowed = match child.tag_name().name() {
            "UserId" | "ExecutionTimeLimit" => true, // SID is verified by COM
            "Enabled" => matches!(text, "true" | "1"),
            "Delay" => zero_duration(text),
            _ => false,
        };
        ensure!(allowed, "unexpected logon trigger conditions");
    }

    // Both battery guards default to true. These overrides must be present.
    for field in ["DisallowStartIfOnBatteries", "StopIfGoingOnBatteries"] {
        ensure!(
            one(settings, field).is_ok_and(|node| matches!(node.text(), Some("false" | "0"))),
            "unexpected logon task setting ({field})"
        );
    }
    let mut seen = HashSet::new();
    for child in settings.children().filter(Node::is_element) {
        let field = child.tag_name().name();
        let text = child.text().unwrap_or_default();
        let allowed = match field {
            "DisallowStartIfOnBatteries" | "StopIfGoingOnBatteries" | "ExecutionTimeLimit" => true,
            "MultipleInstancesPolicy" => text == "IgnoreNew",
            "Enabled" | "AllowStartOnDemand" | "AllowHardTerminate" => matches!(text, "true" | "1"),
            "RunOnlyIfIdle"
            | "RunOnlyIfNetworkAvailable"
            | "StartWhenAvailable"
            | "WakeToRun"
            | "Hidden"
            | "DisallowStartOnRemoteAppSession" => matches!(text, "false" | "0"),
            // Server 2022 can persist true even when the v1.3 XML omits
            // this flag or requests false (Microsoft Q&A 6017181). Either
            // engine must satisfy the same trigger and launch policies.
            "UseUnifiedSchedulingEngine" => matches!(text, "true" | "1" | "false" | "0"),
            "Priority" => text == "7",
            "DeleteExpiredTaskAfter" => zero_duration(text),
            // Inert when RunOnlyIfIdle/RunOnlyIfNetworkAvailable are false.
            "IdleSettings" | "NetworkSettings" => true,
            "RestartOnFailure" | "MaintenanceSettings" | "Volatile" | "NetworkProfileName" => false,
            // Never include an unrecognized XML name or any value in errors.
            _ => bail!("unrecognized logon task setting"),
        };
        ensure!(
            allowed
                && child.tag_name().namespace() == Some(NS)
                && seen.insert(field)
                && (matches!(field, "IdleSettings" | "NetworkSettings")
                    || (child.attributes().next().is_none() && child.children().count() == 1)),
            "unexpected logon task setting ({field})"
        );
    }
    Ok(())
}
