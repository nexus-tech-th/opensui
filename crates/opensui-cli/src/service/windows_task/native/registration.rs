//! Rollback is scoped to one successful TASK_CREATE. Reuse and daemon startup
//! are outside that scope, even if either fails.
use super::{
    definition, stopped, IRegisteredTask, ITaskFolder, Task, TASK_LOGON_INTERACTIVE_TOKEN,
};
use anyhow::{anyhow, bail, ensure, Result};
use uuid::Uuid;
use windows::core::BSTR;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, VARIANT_TRUE};
use windows::Win32::System::TaskScheduler::{TASK_CREATE, TASK_DONT_ADD_PRINCIPAL_ACE};
use windows::Win32::System::Variant::VARIANT;

const RECOVERY: &str = "Windows logon task verification failed and automatic cleanup could not be confirmed. Use `opensui service logs` to locate the task in Task Scheduler. Confirm its owner, action and stopped state before removing it manually or retrying.";

impl Task {
    pub(super) fn install_registration(
        &self,
        root: &ITaskFolder,
        arguments: &str,
    ) -> Result<IRegisteredTask> {
        if let Some(existing) = self.find(root)? {
            ensure!(
                self.verify(&existing)? == arguments,
                "Windows logon task already has different options. Run `opensui service uninstall` first"
            );
            return Ok(existing);
        }

        let attempt = Uuid::new_v4();
        let xml = self.render_xml(arguments, Some(attempt));
        Pending::create(self, root, arguments, attempt, &xml)?.finish()
    }
}

struct Pending<'a> {
    task: &'a Task,
    root: &'a ITaskFolder,
    arguments: &'a str,
    attempt: Uuid,
    body: String,
    enabled: bool,
}

fn read_body(task: &IRegisteredTask, attempt: Uuid, enabled: bool) -> Result<String> {
    // SAFETY: task belongs to the calling thread's COM apartment.
    let xml = unsafe { task.Xml()? };
    definition::registration_body(&String::try_from(xml)?, attempt, enabled)
}

impl<'a> Pending<'a> {
    fn create(
        task: &'a Task,
        root: &'a ITaskFolder,
        arguments: &'a str,
        attempt: Uuid,
        xml: &str,
    ) -> Result<Self> {
        // No update flag: losing a race during creation never arms rollback.
        let acl = format!("O:{0}D:P(A;;FA;;;SY)(A;;FA;;;{0})", task.sid);
        // SAFETY: local folder, disabled task XML, no credentials or runtime arguments.
        let created = unsafe {
            root.RegisterTask(
                &BSTR::from(&task.name),
                &BSTR::from(xml),
                TASK_CREATE.0 | TASK_DONT_ADD_PRINCIPAL_ACE.0,
                &VARIANT::default(),
                &VARIANT::default(),
                TASK_LOGON_INTERACTIVE_TOKEN,
                &VARIANT::from(acl.as_str()),
            )
        }
        .map_err(|_| anyhow!("Could not register the per-user Windows logon task. Check Task Scheduler policy and permissions"))?;

        // Without the original scheduler snapshot we cannot rule out an edit
        // retaining the marker. Never try to delete by name in that case.
        let body = read_body(&created, attempt, false).map_err(|_| anyhow!(RECOVERY))?;
        Ok(Self {
            task,
            root,
            arguments,
            attempt,
            body,
            enabled: false,
        })
    }

    fn fresh(&self) -> Result<IRegisteredTask> {
        // SAFETY: re-open the derived path on this thread. The object returned
        // by RegisterTask alone cannot establish who owns that path now.
        unsafe {
            let task = self.root.GetTask(&BSTR::from(&self.task.name))?;
            ensure!(
                task.Path()? == format!(r"\{}", self.task.name)
                    && self.task.verify_identity(&task)? == self.arguments
                    && task.Enabled()?.as_bool() == self.enabled
                    && read_body(&task, self.attempt, self.enabled)? == self.body,
                "Windows logon task changed during registration"
            );
            Ok(task)
        }
    }

    fn activate(&mut self) -> Result<IRegisteredTask> {
        // The snapshot excludes only the independently checked task Enabled
        // flag. The trigger and all other launch policy must already be valid.
        definition::verify(&self.body)?;
        let staged = self.fresh()?;
        ensure!(stopped(&staged)?, "new Windows logon task is active");
        // SAFETY: this is the freshly verified, disabled, inactive registration.
        unsafe { staged.SetEnabled(VARIANT_TRUE)? };
        self.enabled = true;
        self.fresh()
    }

    fn rollback(&self) -> Result<()> {
        // A rejected launch policy must never authorize ordinary control. Only
        // undo our unchanged, inactive create, with fresh owner/ACL and action
        // checks. Scheduler has no conditional delete, so do no other work here.
        let name = BSTR::from(&self.task.name);
        let checked = self.fresh()?;
        ensure!(stopped(&checked)?, "new Windows logon task is active");
        // SAFETY: the derived name is the path just verified on this thread.
        unsafe {
            self.root.DeleteTask(&name, 0)?;
            ensure!(
                matches!(self.root.GetTask(&name), Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult()),
                "could not confirm rollback"
            );
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<IRegisteredTask> {
        // Do not propagate COM strings, the task XML or launch options.
        match self.activate() {
            Ok(task) => Ok(task),
            Err(_) if self.rollback().is_ok() => {
                bail!(
                    "Windows logon task verification failed. The new registration was rolled back."
                )
            }
            Err(_) => bail!(RECOVERY),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{current_sid, with_scheduler};
    use super::*;

    struct Fixture<'a>(Pending<'a>);

    impl Drop for Fixture<'_> {
        fn drop(&mut self) {
            // Assertion failure cleanup has the same identity and inactivity
            // requirements as production. Never stop a task in this test.
            let _ = self.0.rollback();
        }
    }

    #[tokio::test]
    async fn real_scheduler_rolls_back_only_the_failed_create() {
        // Match the native lifecycle suite. Ordinary developer test runs must
        // never modify Task Scheduler. Hosted Windows runs this unconditionally.
        let hosted = std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
            && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted");
        if !hosted && std::env::var("OPENSUI_TEST_WINDOWS_LOGON_TASK").as_deref() != Ok("1") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let exe = temp.path().join("rollback fixture.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        let task = Task::new(current_sid().unwrap(), &exe).unwrap();
        with_scheduler(task, |task, root| {
            let name = BSTR::from(&task.name);
            // SAFETY: local root in the test's apartment, unique temporary executable.
            let absent = || {
                matches!(unsafe { root.GetTask(&name) },
                Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult())
            };
            assert!(absent());
            let args = "--help";
            let id = Uuid::new_v4();
            let staged = task.render_xml(args, Some(id));
            // Legal Scheduler XML, but unacceptable for the OpenSUI daemon.
            // Exercise the real create, verification, fresh lookup and delete.
            let mismatch = staged.replace(
                "<StopIfGoingOnBatteries>false",
                "<StopIfGoingOnBatteries>true",
            );
            assert!(mismatch != staged);
            let mut failed = Fixture(Pending::create(task, root, args, id, &mismatch)?);
            assert!(failed.0.fresh().is_ok());
            assert!(definition::verify(&failed.0.body).is_err());
            let error = failed.0.finish().expect_err("mismatched policy accepted");
            assert!(error.to_string().contains("rolled back"));
            assert!(absent(), "rollback left the failed registration behind");

            // Reuse the path and deterministic Source, once with a different
            // nonce alone and once with the copied nonce but a modified policy.
            let other = Uuid::new_v4();
            for (replacement_id, xml) in [
                (other, mismatch.replace(&id.to_string(), &other.to_string())),
                (id, staged),
            ] {
                let replacement = Fixture(Pending::create(task, root, args, replacement_id, &xml)?);
                assert!(task.install_registration(root, args).is_err());
                assert!(
                    replacement.0.fresh().is_ok(),
                    "pre-existing task was changed or deleted"
                );
                assert!(Pending::create(task, root, args, id, &mismatch).is_err());
                let refused = failed.0.finish().expect_err("replacement was accepted");
                assert!(refused.to_string() == RECOVERY);
                assert!(
                    replacement.0.fresh().is_ok(),
                    "replacement was changed or deleted"
                );
                drop(replacement);
                assert!(absent(), "fixture cleanup failed");
            }
            Ok(())
        })
        .await
        .unwrap_or_else(|_| panic!("Windows rollback fixture setup or verification failed"));
    }
}
