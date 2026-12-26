// Consolidated HTTP integration test harness for opensui-server.
// Running pure-token suites in one binary eliminates 10 duplicate linked executables;
// suites that mutate process-global cwd/HOME/OPENSUI_WEB_DIST remain standalone binaries.

mod applications_api;
mod easy_access_http;
mod llm_wiki_http;
mod multi_machine_http;
mod pairing_cancellation;
mod pairing_phase2;
mod project_team_slug_api;
mod provider_auth_and_daily_driver_e2e;
mod rsi_http;
mod security_hardening;
mod wave4b_http;
mod wave4e_http;
