use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};
use url::Url;

const MAX_EXTERNAL_URL_BYTES: usize = 4096;
const MAX_INFLIGHT_EXTERNAL_OPENS: usize = 8;
const MAX_EXTERNAL_OPEN_REAPER_ENTRIES: usize = 64;
const EXTERNAL_OPEN_REAPER_POLL_INTERVAL: Duration = Duration::from_millis(50);
const EXTERNAL_OPEN_WAIT_GRACE: Duration = Duration::from_secs(5);

struct ExternalOpenLimiter {
    inflight: AtomicUsize,
    reaper_entries: AtomicUsize,
}

impl ExternalOpenLimiter {
    const fn new() -> Self {
        Self {
            inflight: AtomicUsize::new(0),
            reaper_entries: AtomicUsize::new(0),
        }
    }

    fn try_acquire(&self) -> Result<ExternalOpenPermit<'_>, String> {
        let inflight_slot = acquire_external_open_counter(
            &self.inflight,
            MAX_INFLIGHT_EXTERNAL_OPENS,
            || {
                format!(
                    "too many external URL open operations are already in flight; at most {MAX_INFLIGHT_EXTERNAL_OPENS} browser openers may be pending"
                )
            },
        )?;
        let reaper_slot = acquire_external_open_counter(
            &self.reaper_entries,
            MAX_EXTERNAL_OPEN_REAPER_ENTRIES,
            || {
                format!(
                    "too many external URL opener processes are still tracked for reaping; at most {MAX_EXTERNAL_OPEN_REAPER_ENTRIES} may be retained"
                )
            },
        )?;
        Ok(ExternalOpenPermit {
            inflight_slot: Some(inflight_slot),
            _reaper_slot: reaper_slot,
        })
    }
}

fn acquire_external_open_counter<'a, F>(
    counter: &'a AtomicUsize,
    limit: usize,
    error_message: F,
) -> Result<ExternalOpenSlot<'a>, String>
where
    F: FnOnce() -> String,
{
    let mut current = counter.load(Ordering::Acquire);
    loop {
        if current >= limit {
            return Err(error_message());
        }
        match counter.compare_exchange_weak(
            current,
            current + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return Ok(ExternalOpenSlot { counter }),
            Err(actual) => current = actual,
        }
    }
}

struct ExternalOpenSlot<'a> {
    counter: &'a AtomicUsize,
}

impl Drop for ExternalOpenSlot<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

struct ExternalOpenPermit<'a> {
    inflight_slot: Option<ExternalOpenSlot<'a>>,
    _reaper_slot: ExternalOpenSlot<'a>,
}

impl ExternalOpenPermit<'_> {
    fn release_inflight_slot(&mut self) {
        drop(self.inflight_slot.take());
    }
}

static EXTERNAL_OPEN_LIMITER: ExternalOpenLimiter = ExternalOpenLimiter::new();

struct ExternalOpenChild<'a> {
    child: Child,
    program: &'static str,
    spawned_at: Instant,
    permit: ExternalOpenPermit<'a>,
    inspection_error_logged: bool,
}

fn external_open_reaper_sender() -> Result<SyncSender<ExternalOpenChild<'static>>, String> {
    static REAPER_SENDER: OnceLock<Result<SyncSender<ExternalOpenChild<'static>>, String>> =
        OnceLock::new();
    REAPER_SENDER
        .get_or_init(|| {
            let (sender, receiver) = sync_channel(MAX_EXTERNAL_OPEN_REAPER_ENTRIES);
            thread::Builder::new()
                .name("opensui-external-open-reaper".to_owned())
                .spawn(move || external_open_reaper_loop(receiver))
                .map(|_| sender)
                .map_err(|error| format!("failed to start external URL opener reaper: {error}"))
        })
        .clone()
}

fn external_open_reaper_loop(receiver: Receiver<ExternalOpenChild<'static>>) {
    let mut pending = Vec::new();
    loop {
        match receiver.recv_timeout(EXTERNAL_OPEN_REAPER_POLL_INTERVAL) {
            Ok(tracked) => pending.push(tracked),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        while let Ok(tracked) = receiver.try_recv() {
            pending.push(tracked);
        }
        reap_external_open_children(&mut pending);
    }

    for mut tracked in pending {
        tracked.permit.release_inflight_slot();
    }
}

fn reap_external_open_children(pending: &mut Vec<ExternalOpenChild<'_>>) {
    let mut index = 0;
    while index < pending.len() {
        let remove = {
            let tracked = &mut pending[index];
            match tracked.child.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        eprintln!(
                            "system browser opener `{}` exited unsuccessfully: {status}",
                            tracked.program
                        );
                    }
                    true
                }
                Ok(None) if tracked.spawned_at.elapsed() >= EXTERNAL_OPEN_WAIT_GRACE => {
                    if tracked.permit.inflight_slot.is_some() {
                        eprintln!(
                            "system browser opener `{}` exceeded its bounded wait grace; releasing its rate-limit slot while continuing to reap it in the background",
                            tracked.program
                        );
                        tracked.permit.release_inflight_slot();
                    }
                    false
                }
                Ok(None) => false,
                Err(error) => {
                    if !tracked.inspection_error_logged {
                        eprintln!(
                            "failed to inspect system browser opener `{}`: {error}",
                            tracked.program
                        );
                        tracked.inspection_error_logged = true;
                    }
                    false
                }
            }
        };
        if remove {
            pending.swap_remove(index);
        } else {
            index += 1;
        }
    }
}

pub fn validate_external_url(raw: &str) -> Result<String, String> {
    if raw.len() > MAX_EXTERNAL_URL_BYTES {
        return Err(format!(
            "external URL is too long: {} bytes exceeds the {MAX_EXTERNAL_URL_BYTES} byte limit",
            raw.len()
        ));
    }
    if raw.chars().any(|character| character.is_ascii_control()) {
        return Err("external URL must not contain ASCII control characters".to_owned());
    }

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("external URL must not be empty".to_owned());
    }
    if trimmed.starts_with('-') {
        return Err("external URL must not start with `-`".to_owned());
    }

    let parsed =
        Url::parse(trimmed).map_err(|error| format!("external URL is invalid: {error}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("external URL must not contain embedded credentials".to_owned());
    }

    match parsed.scheme() {
        "https" => match parsed.host_str() {
            Some(host) if !host.is_empty() => {}
            _ => return Err("https external URL must include a non-empty host".to_owned()),
        },
        "http" => match parsed.host_str() {
            Some("localhost" | "127.0.0.1" | "[::1]") => {}
            Some(host) => {
                return Err(format!(
                    "plain http external URL host `{host}` is not loopback; only localhost, 127.0.0.1, or [::1] are allowed"
                ));
            }
            None => {
                return Err("plain http external URL must include a loopback host".to_owned());
            }
        },
        scheme => {
            return Err(format!(
                "external URL scheme `{scheme}` is not allowed; use https or loopback http"
            ));
        }
    }

    Ok(parsed.as_str().to_owned())
}

#[cfg(target_os = "macos")]
pub fn build_open_command_spec(validated_url: &str) -> (&'static str, Vec<String>) {
    ("open", vec![validated_url.to_owned()])
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn build_open_command_spec(validated_url: &str) -> (&'static str, Vec<String>) {
    ("xdg-open", vec![validated_url.to_owned()])
}

#[cfg(windows)]
pub fn build_open_command_spec(validated_url: &str) -> (&'static str, Vec<String>) {
    (
        "rundll32",
        vec![
            "url.dll,FileProtocolHandler".to_owned(),
            validated_url.to_owned(),
        ],
    )
}

pub fn open_external_url_blocking(raw: &str) -> Result<(), String> {
    let validated_url = validate_external_url(raw)?;
    let reaper = external_open_reaper_sender()?;
    let permit = EXTERNAL_OPEN_LIMITER.try_acquire()?;
    let (program, args) = build_open_command_spec(&validated_url);
    let child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("failed to launch system browser opener `{program}`: {error}"))?;

    let tracked = ExternalOpenChild {
        child,
        program,
        spawned_at: Instant::now(),
        permit,
        inspection_error_logged: false,
    };
    if let Err(error) = reaper.send(tracked) {
        let mut tracked = error.0;
        let _ = tracked.child.kill();
        let _ = tracked.child.wait();
        return Err(
            "external URL opener reaper is unavailable; the spawned browser opener was terminated"
                .to_owned(),
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_rejected(raw: &str, expected: &str) {
        let error = validate_external_url(raw).expect_err("URL must be rejected");
        assert!(
            error.contains(expected),
            "error `{error}` should contain `{expected}`"
        );
    }

    #[test]
    fn https_oauth_url_with_ampersand_query_is_accepted() {
        let raw = "https://example.com/oauth?a=1&b=2";
        assert_eq!(validate_external_url(raw), Ok(raw.to_owned()));
    }

    #[test]
    fn surrounding_whitespace_is_trimmed_before_validation() {
        assert_eq!(
            validate_external_url("  https://example.com/docs  "),
            Ok("https://example.com/docs".to_owned())
        );
    }

    #[test]
    fn loopback_http_urls_are_accepted() {
        for raw in [
            "http://127.0.0.1:4747/chat",
            "http://localhost:8080/callback?code=abc",
            "http://[::1]:4747/",
        ] {
            assert_eq!(validate_external_url(raw), Ok(raw.to_owned()));
        }
    }

    #[test]
    fn plain_http_to_a_non_loopback_host_is_rejected() {
        assert_rejected("http://example.com", "not loopback");
        assert_rejected("http://127.0.0.2:4747/", "not loopback");
    }

    #[test]
    fn unsafe_and_non_browser_schemes_are_rejected() {
        for raw in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "ssh://host",
            "ftp://example.com/file",
            "mailto:user@example.com",
            "custom://example.com",
        ] {
            assert_rejected(raw, "scheme");
        }
    }

    #[test]
    fn embedded_credentials_are_rejected_even_for_allowed_schemes() {
        assert_rejected("https://user:pass@example.com", "credentials");
        assert_rejected("https://user@example.com", "credentials");
        assert_rejected("http://user:pass@127.0.0.1:4747/", "credentials");
    }

    #[test]
    fn ascii_control_characters_are_rejected_before_trimming() {
        for raw in [
            "https://example.com/\n",
            "https://example.com/\r",
            "https://example.com/\0path",
            "\thttps://example.com/",
            "https://example.com/\u{000b}",
            "https://example.com/\u{007f}",
        ] {
            assert_rejected(raw, "control characters");
        }
    }

    #[test]
    fn empty_oversized_and_flag_like_urls_are_rejected() {
        assert_rejected("", "empty");
        assert_rejected("   ", "empty");
        assert_rejected("-https://example.com/", "must not start with `-`");

        let oversized = format!("https://example.com/{}", "a".repeat(MAX_EXTERNAL_URL_BYTES));
        assert!(oversized.len() > MAX_EXTERNAL_URL_BYTES);
        assert_rejected(&oversized, "too long");
    }

    #[test]
    fn opener_command_passes_ampersand_query_as_one_argument_without_shell() {
        let url = validate_external_url("https://example.com/oauth?client_id=x&state=y")
            .expect("OAuth URL is valid");
        let (program, args) = build_open_command_spec(&url);

        #[cfg(target_os = "macos")]
        {
            assert_eq!(program, "open");
            assert_eq!(args, vec![url.clone()]);
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            assert_eq!(program, "xdg-open");
            assert_eq!(args, vec![url.clone()]);
        }
        #[cfg(windows)]
        {
            assert_eq!(program, "rundll32");
            assert_eq!(
                args,
                vec!["url.dll,FileProtocolHandler".to_owned(), url.clone()]
            );
        }

        assert_eq!(args.last(), Some(&url));
        assert!(!args.iter().any(|argument| matches!(
            argument.as_str(),
            "cmd" | "cmd.exe" | "/C" | "start" | "sh" | "-c"
        )));
    }

    #[test]
    fn external_open_slots_are_bounded_and_released_by_raii_guards() {
        let limiter = ExternalOpenLimiter::new();
        let mut slots = Vec::new();
        for _ in 0..MAX_INFLIGHT_EXTERNAL_OPENS {
            slots.push(
                limiter
                    .try_acquire()
                    .expect("slot within the bound is acquired"),
            );
        }
        assert_eq!(
            limiter.inflight.load(Ordering::Acquire),
            MAX_INFLIGHT_EXTERNAL_OPENS
        );

        let error = match limiter.try_acquire() {
            Ok(_) => panic!("the bounded opener slot limit must reject excess work"),
            Err(error) => error,
        };
        assert!(error.contains("too many external URL open operations"));
        assert_eq!(
            limiter.inflight.load(Ordering::Acquire),
            MAX_INFLIGHT_EXTERNAL_OPENS
        );

        drop(slots.pop());
        assert_eq!(
            limiter.inflight.load(Ordering::Acquire),
            MAX_INFLIGHT_EXTERNAL_OPENS - 1
        );
        slots.push(
            limiter
                .try_acquire()
                .expect("a released RAII slot can be reused"),
        );
        assert_eq!(
            limiter.inflight.load(Ordering::Acquire),
            MAX_INFLIGHT_EXTERNAL_OPENS
        );
        drop(slots);
        assert_eq!(limiter.inflight.load(Ordering::Acquire), 0);
    }

    #[test]
    fn reaper_table_stays_bounded_after_inflight_slots_are_released() {
        let limiter = ExternalOpenLimiter::new();
        let mut permits = Vec::new();
        for _ in 0..MAX_EXTERNAL_OPEN_REAPER_ENTRIES {
            let mut permit = limiter
                .try_acquire()
                .expect("reaper entry within the bound is acquired");
            permit.release_inflight_slot();
            permits.push(permit);
        }
        assert_eq!(limiter.inflight.load(Ordering::Acquire), 0);
        assert_eq!(
            limiter.reaper_entries.load(Ordering::Acquire),
            MAX_EXTERNAL_OPEN_REAPER_ENTRIES
        );

        let error = match limiter.try_acquire() {
            Ok(_) => panic!("the bounded reaper table must reject excess tracking"),
            Err(error) => error,
        };
        assert!(error.contains("still tracked for reaping"));
        assert_eq!(limiter.inflight.load(Ordering::Acquire), 0);

        drop(permits.pop());
        assert_eq!(
            limiter.reaper_entries.load(Ordering::Acquire),
            MAX_EXTERNAL_OPEN_REAPER_ENTRIES - 1
        );
        permits.push(
            limiter
                .try_acquire()
                .expect("a reaped table entry can be reused"),
        );
        drop(permits);
        assert_eq!(limiter.inflight.load(Ordering::Acquire), 0);
        assert_eq!(limiter.reaper_entries.load(Ordering::Acquire), 0);
    }

    #[cfg(unix)]
    #[test]
    fn reaper_reaps_exited_opener_and_releases_its_slot() {
        let limiter = ExternalOpenLimiter::new();
        let permit = limiter
            .try_acquire()
            .expect("test opener permit is acquired");
        let child = Command::new("/bin/sh")
            .arg("-c")
            .arg("exit 0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("short-lived test opener spawns");
        let mut pending = vec![ExternalOpenChild {
            child,
            program: "test-opener",
            spawned_at: Instant::now(),
            permit,
            inspection_error_logged: false,
        }];

        for _ in 0..100 {
            reap_external_open_children(&mut pending);
            if pending.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }

        assert!(pending.is_empty(), "exited opener was not reaped");
        assert_eq!(limiter.inflight.load(Ordering::Acquire), 0);
    }

    #[cfg(unix)]
    #[test]
    fn reaper_releases_slot_without_killing_long_running_opener_and_reaps_it_later() {
        let limiter = ExternalOpenLimiter::new();
        let permit = limiter
            .try_acquire()
            .expect("test opener permit is acquired");
        let child = Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("long-running test opener spawns");
        let spawned_at = Instant::now()
            .checked_sub(EXTERNAL_OPEN_WAIT_GRACE + Duration::from_millis(1))
            .expect("test monotonic clock can represent an expired opener");
        let mut pending = vec![ExternalOpenChild {
            child,
            program: "test-opener",
            spawned_at,
            permit,
            inspection_error_logged: false,
        }];

        reap_external_open_children(&mut pending);

        assert_eq!(
            pending.len(),
            1,
            "a live opener must not be killed or synchronously discarded after the grace period"
        );
        assert_eq!(limiter.inflight.load(Ordering::Acquire), 0);
        assert_eq!(limiter.reaper_entries.load(Ordering::Acquire), 1);

        pending[0]
            .child
            .kill()
            .expect("test opener cleanup signal is sent");
        for _ in 0..100 {
            reap_external_open_children(&mut pending);
            if pending.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }

        assert!(pending.is_empty(), "exited opener was not reaped");
        assert_eq!(limiter.reaper_entries.load(Ordering::Acquire), 0);
    }

    #[test]
    fn clean_browser_urls_are_accepted_and_injection_like_urls_are_rejected() {
        assert!(validate_external_url("https://example.com/callback?code=abc&state=xyz").is_ok());
        assert!(validate_external_url("http://127.0.0.1:4310/health").is_ok());
        for raw in [
            "javascript:alert(1)",
            "https://user:pass@example.com/",
            "https://example.com/\r\ninjected",
            "http://example.com/",
        ] {
            assert!(
                validate_external_url(raw).is_err(),
                "unsafe external URL was accepted: {raw:?}"
            );
        }
    }

    #[test]
    fn blocking_open_rejects_unsafe_urls_before_spawning_an_opener() {
        let error = open_external_url_blocking("javascript:alert(1)")
            .expect_err("unsafe schemes never reach the OS opener");
        assert!(error.contains("scheme"));
    }
}
