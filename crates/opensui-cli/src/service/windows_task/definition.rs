//! Verify the registered XML, including fields the singular COM Principal
//! property cannot represent. COM separately resolves names to SIDs and checks
//! the actual Exec action. Never compare serialized XML or echo it in errors.
use anyhow::{ensure, Context, Result};
use roxmltree::{Document, Node};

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

pub(super) fn verify(xml: &str) -> Result<()> {
    let doc = Document::parse(xml).map_err(|_| anyhow::anyhow!("invalid registered task XML"))?;
    let root = doc.root_element();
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

    // The scheduler has separate task and trigger limits. An omitted limit
    // can default to 72 hours, so explicitly require unlimited in both.
    let logon = one(one(root, "Triggers")?, "LogonTrigger")?;
    let settings = one(root, "Settings")?;
    for node in [logon, settings] {
        ensure!(
            one(node, "ExecutionTimeLimit")?
                .text()
                .is_some_and(zero_duration),
            "unexpected logon task time limit"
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
            matches!(one(settings, field)?.text(), Some("false" | "0")),
            "unexpected logon task battery policy"
        );
    }
    for child in settings.children().filter(Node::is_element) {
        let text = child.text().unwrap_or_default();
        let allowed = match child.tag_name().name() {
            "DisallowStartIfOnBatteries" | "StopIfGoingOnBatteries" | "ExecutionTimeLimit" => true,
            "MultipleInstancesPolicy" => text == "IgnoreNew",
            "Enabled" | "AllowStartOnDemand" | "AllowHardTerminate" => matches!(text, "true" | "1"),
            "RunOnlyIfIdle"
            | "RunOnlyIfNetworkAvailable"
            | "StartWhenAvailable"
            | "WakeToRun"
            | "Hidden"
            | "DisallowStartOnRemoteAppSession"
            | "UseUnifiedSchedulingEngine" => matches!(text, "false" | "0"),
            "Priority" => text == "7",
            "DeleteExpiredTaskAfter" => zero_duration(text),
            // Inert when RunOnlyIfIdle/RunOnlyIfNetworkAvailable are false.
            "IdleSettings" | "NetworkSettings" => true,
            _ => false, // includes RestartOnFailure and MaintenanceSettings
        };
        ensure!(allowed, "unexpected logon task settings");
    }
    Ok(())
}
