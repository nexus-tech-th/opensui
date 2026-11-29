use crate::mcp_provisioned::provisioned_stdio_spec;
use opensui_protocol::{
    ApplicationAuthKind, ApplicationCatalogEntry, ApplicationCredentialField,
    ApplicationCredentialTarget, ApplicationPromptExample, ApplicationTransport,
};

fn prompts(slug: &str, items: &[&str]) -> Vec<ApplicationPromptExample> {
    items
        .iter()
        .enumerate()
        .map(|(index, text)| ApplicationPromptExample {
            id: format!("{slug}-prompt-{}", index + 1),
            text: (*text).to_string(),
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn oauth_entry(
    slug: &str,
    name: &str,
    tagline: &str,
    description: &str,
    category: &str,
    creator_name: &str,
    icon_emoji: &str,
    icon_color: &str,
    url: &str,
    prompt_items: &[&str],
    website_url: &str,
    docs_url: &str,
) -> ApplicationCatalogEntry {
    entry(
        slug,
        name,
        tagline,
        description,
        category,
        creator_name,
        icon_emoji,
        icon_color,
        ApplicationTransport::Http,
        Some(url),
        None,
        &[],
        ApplicationAuthKind::OAuthLink,
        vec![bearer_header(
            "Access token",
            "Paste a provider-issued access token",
            "Use a token issued for this MCP server.",
        )],
        prompt_items,
        Some(website_url),
        Some(docs_url),
    )
}

#[allow(clippy::too_many_arguments)]
fn http_api_key_entry(
    slug: &str,
    name: &str,
    tagline: &str,
    description: &str,
    category: &str,
    creator_name: &str,
    icon_emoji: &str,
    icon_color: &str,
    url: &str,
    credential_fields: Vec<ApplicationCredentialField>,
    prompt_items: &[&str],
    website_url: &str,
    docs_url: &str,
) -> ApplicationCatalogEntry {
    entry(
        slug,
        name,
        tagline,
        description,
        category,
        creator_name,
        icon_emoji,
        icon_color,
        ApplicationTransport::Http,
        Some(url),
        None,
        &[],
        ApplicationAuthKind::ApiKey,
        credential_fields,
        prompt_items,
        Some(website_url),
        Some(docs_url),
    )
}

#[allow(clippy::too_many_arguments)]
fn stdio_entry(
    slug: &str,
    name: &str,
    tagline: &str,
    description: &str,
    category: &str,
    creator_name: &str,
    icon_emoji: &str,
    icon_color: &str,
    command: &str,
    args: &[&str],
    auth_kind: ApplicationAuthKind,
    credential_fields: Vec<ApplicationCredentialField>,
    prompt_items: &[&str],
    website_url: &str,
    docs_url: &str,
) -> ApplicationCatalogEntry {
    entry(
        slug,
        name,
        tagline,
        description,
        category,
        creator_name,
        icon_emoji,
        icon_color,
        ApplicationTransport::Stdio,
        None,
        Some(command),
        args,
        auth_kind,
        credential_fields,
        prompt_items,
        Some(website_url),
        Some(docs_url),
    )
}

#[allow(clippy::too_many_arguments)]
fn entry(
    slug: &str,
    name: &str,
    tagline: &str,
    description: &str,
    category: &str,
    creator_name: &str,
    icon_emoji: &str,
    icon_color: &str,
    transport: ApplicationTransport,
    default_url: Option<&str>,
    default_command: Option<&str>,
    default_args: &[&str],
    auth_kind: ApplicationAuthKind,
    credential_fields: Vec<ApplicationCredentialField>,
    prompt_items: &[&str],
    website_url: Option<&str>,
    docs_url: Option<&str>,
) -> ApplicationCatalogEntry {
    ApplicationCatalogEntry {
        slug: slug.into(),
        name: name.into(),
        tagline: tagline.into(),
        description: description.into(),
        category: category.into(),
        creator_name: creator_name.into(),
        icon_emoji: icon_emoji.into(),
        icon_color: icon_color.into(),
        transport,
        default_url: default_url.map(str::to_string),
        default_command: default_command.map(str::to_string),
        default_args: default_args.iter().map(|arg| (*arg).to_string()).collect(),
        auth_kind,
        credential_fields,
        prompts: prompts(slug, prompt_items),
        website_url: website_url.map(str::to_string),
        docs_url: docs_url.map(str::to_string),
        stdio_provisioning: if transport == ApplicationTransport::Stdio {
            provisioned_stdio_spec(slug).map(|spec| spec.provisioning())
        } else {
            None
        },
        stdio_availability: None,
    }
}

fn bearer_header(label: &str, placeholder: &str, help: &str) -> ApplicationCredentialField {
    ApplicationCredentialField {
        key: "Authorization".into(),
        label: label.into(),
        target: ApplicationCredentialTarget::Header,
        header_prefix: Some("Bearer ".into()),
        placeholder: placeholder.into(),
        required: true,
        help: Some(help.into()),
    }
}

fn env_secret(key: &str, label: &str, placeholder: &str, help: &str) -> ApplicationCredentialField {
    ApplicationCredentialField {
        key: key.into(),
        label: label.into(),
        target: ApplicationCredentialTarget::Env,
        header_prefix: None,
        placeholder: placeholder.into(),
        required: true,
        help: Some(help.into()),
    }
}

/// Curated built-in application directory. Entries contain wiring metadata and
/// documentation only — never usable credential material.
pub fn builtin_application_catalog() -> Vec<ApplicationCatalogEntry> {
    vec![
        http_api_key_entry(
            "github",
            "GitHub",
            "Issues, PRs, code search, and repository automation",
            "GitHub's hosted MCP server for reading repositories, triaging issues, reviewing pull requests, and coordinating development work.",
            "coding",
            "GitHub",
            "🐙",
            "#6e56cf",
            "https://api.githubcopilot.com/mcp/",
            vec![bearer_header(
                "GitHub personal access token",
                "Paste a fine-grained GitHub token",
                "Use a least-privilege fine-grained token scoped only to the repositories agents need.",
            )],
            &[
                "Summarize the open pull requests that need my review.",
                "Find the issue about the login regression and draft a implementation plan.",
                "Compare the latest CI failure with the most recent passing commit.",
            ],
            "https://github.com",
            "https://github.com/github/github-mcp-server",
        ),
        oauth_entry(
            "linear",
            "Linear",
            "Issue tracking and product execution",
            "Linear's authenticated remote MCP server for searching, creating, updating, and triaging issues, projects, cycles, and documents.",
            "productivity",
            "Linear",
            "📐",
            "#5e6ad2",
            "https://mcp.linear.app/mcp",
            &[
                "Show my highest-priority open Linear issues for this week.",
                "Create a bug issue for the intermittent checkout failure with reproduction steps.",
                "Summarize blockers across the current cycle.",
            ],
            "https://linear.app",
            "https://linear.app/docs/mcp",
        ),
        oauth_entry(
            "sentry",
            "Sentry",
            "Errors, traces, and release health",
            "Sentry's hosted MCP server for investigating production errors, analyzing performance traces, triaging issues, and searching Sentry documentation.",
            "coding",
            "Sentry",
            "🚨",
            "#f43f5e",
            "https://mcp.sentry.dev/mcp",
            &[
                "Find the most frequent production error in the last 24 hours and explain the stack trace.",
                "Compare release health before and after the latest deploy.",
                "List unresolved issues affecting checkout and suggest the next fix.",
            ],
            "https://sentry.io",
            "https://mcp.sentry.dev/",
        ),
        oauth_entry(
            "supabase",
            "Supabase",
            "Postgres projects, edge functions, and schema help",
            "Supabase's hosted MCP server for inspecting projects, querying database metadata, reading docs, and managing development resources with account-scoped permissions.",
            "coding",
            "Supabase",
            "⚡",
            "#3ecf8e",
            "https://mcp.supabase.com/mcp",
            &[
                "Inspect the schema for the orders table and suggest a safe migration.",
                "Explain why this Supabase query is slow and propose indexes.",
                "Find the relevant Supabase docs for row-level security policies.",
            ],
            "https://supabase.com",
            "https://supabase.com/docs/guides/ai-tools/mcp",
        ),
        oauth_entry(
            "cloudflare",
            "Cloudflare",
            "Workers, DNS, R2, Zero Trust, and docs",
            "Cloudflare's managed MCP server exposes the Cloudflare API and developer documentation through a compact search-and-execute interface.",
            "coding",
            "Cloudflare",
            "☁️",
            "#f97316",
            "https://mcp.cloudflare.com/mcp",
            &[
                "List recent Workers deployment failures and inspect the relevant logs.",
                "Find the Cloudflare documentation for durable object migrations.",
                "Audit the DNS records for the staging domain before release.",
            ],
            "https://cloudflare.com",
            "https://developers.cloudflare.com/agents/model-context-protocol/cloudflare/servers-for-cloudflare/",
        ),
        oauth_entry(
            "vercel",
            "Vercel",
            "Projects, deployments, logs, and web analytics",
            "Vercel's official remote MCP server for navigating documentation, managing projects and deployments, inspecting logs, and querying analytics.",
            "coding",
            "Vercel",
            "▲",
            "#111827",
            "https://mcp.vercel.com",
            &[
                "Explain why the latest preview deployment failed.",
                "List production deployments from this week and flag risky changes.",
                "Find the Vercel documentation for rolling back a deployment.",
            ],
            "https://vercel.com",
            "https://vercel.com/docs/agent-resources/vercel-mcp",
        ),
        http_api_key_entry(
            "context7",
            "Context7",
            "Fresh library documentation in context",
            "Upstash Context7 provides current, version-specific library documentation and code examples through a hosted MCP endpoint or local stdio server.",
            "coding",
            "Upstash",
            "📚",
            "#8b5cf6",
            "https://mcp.context7.com/mcp",
            vec![bearer_header(
                "Context7 API key",
                "Paste your Context7 API key",
                "Create a key in the Context7 dashboard; store it in the vault, never in project config.",
            )],
            &[
                "Look up the current React Three Fiber API for adaptive rendering.",
                "Find examples for the latest Stripe webhook signature verification.",
                "Compare the current Tokio timeout and interval APIs before editing the runtime loop.",
            ],
            "https://context7.com",
            "https://context7.com/docs/resources/all-clients",
        ),
        stdio_entry(
            "playwright",
            "Playwright",
            "Deterministic browser automation",
            "Microsoft's Playwright MCP server drives real browsers through structured accessibility snapshots for verification, reproduction, and end-to-end automation.",
            "automation",
            "Microsoft",
            "🎭",
            "#16a34a",
            provisioned_stdio_spec("playwright").unwrap().executable_path().as_str(),
            &[],
            ApplicationAuthKind::Local,
            vec![],
            &[
                "Open the local preview, reproduce the broken checkout flow, and report the exact failing step.",
                "Verify that the new mobile navigation can be used with keyboard controls.",
                "Capture the console errors produced when the settings page loads.",
            ],
            "https://playwright.dev",
            "https://playwright.dev/docs/getting-started-mcp",
        ),
        stdio_entry(
            "postgresql",
            "PostgreSQL",
            "Schema inspection, SQL generation, and query analysis",
            "Microsoft's PostgreSQL MCP server connects agents to saved PostgreSQL profiles for schema design, analytics, performance diagnosis, and safe query workflows.",
            "data_analytics",
            "Microsoft",
            "🐘",
            "#336791",
            provisioned_stdio_spec("postgresql").unwrap().executable_path().as_str(),
            &["run"],
            ApplicationAuthKind::ApiKey,
            vec![env_secret(
                "POSTGRES_MCP_CONNECTION_STRING",
                "PostgreSQL connection string",
                "postgres://user:password@host:5432/database",
                "Use a least-privilege read-only role whenever possible; writes should require an explicit operator choice.",
            )],
            &[
                "Inspect the database schema and propose the safest migration for the new applications table.",
                "Explain the slow query plan and recommend indexes without changing data.",
                "Generate a read-only SQL query for weekly active projects.",
            ],
            "https://www.postgresql.org",
            "https://github.com/microsoft/postgres-mcp",
        ),
        oauth_entry(
            "atlassian",
            "Atlassian",
            "Jira, Confluence, and Teamwork Graph context",
            "Atlassian's remote MCP server connects agents to Jira work items, Confluence knowledge, and cross-product teamwork context using Atlassian account permissions.",
            "productivity",
            "Atlassian",
            "🔷",
            "#2563eb",
            "https://mcp.atlassian.com/v2/mcp",
            &[
                "Summarize the Jira issues blocking the mobile release.",
                "Find the Confluence runbook for production database failover.",
                "Draft a Jira comment with the verified root cause and remediation plan.",
            ],
            "https://www.atlassian.com",
            "https://support.atlassian.com/atlassian-ai-gateway/docs/get-started-with-the-atlassian-remote-mcp-server/",
        ),
        oauth_entry(
            "notion",
            "Notion",
            "Workspace search, docs, and knowledge capture",
            "Notion's hosted MCP server searches and updates workspace pages, databases, and documentation while respecting Notion workspace permissions.",
            "documents",
            "Notion",
            "📝",
            "#737373",
            "https://mcp.notion.com/mcp",
            &[
                "Find the launch checklist and summarize unfinished owner actions.",
                "Create a decision record for the selected MCP gateway design.",
                "Search product specs mentioning per-agent application access control.",
            ],
            "https://www.notion.com",
            "https://developers.notion.com/guides/mcp/get-started-with-mcp",
        ),
        oauth_entry(
            "slack",
            "Slack",
            "Channel context, messaging, and team coordination",
            "Slack's remote MCP server lets approved agents read channel context and coordinate messages inside workspaces where the integration is allowed.",
            "productivity",
            "Slack Technologies",
            "💬",
            "#7c3aed",
            "https://mcp.slack.com/mcp",
            &[
                "Summarize the incident channel since the last deploy without reposting secrets.",
                "Draft a concise status update for the engineering channel.",
                "Find the discussion that decided the migration freeze date.",
            ],
            "https://slack.com",
            "https://docs.slack.dev/ai/slack-mcp-server/connect-to-harnesses/",
        ),
        stdio_entry(
            "discord",
            "Discord",
            "Community channels, moderation, and events",
            "A community-maintained Discord MCP server that connects your own Discord bot to channels, messages, moderation, roles, forums, webhooks, and events.",
            "productivity",
            "PaSympa",
            "🎮",
            "#5865f2",
            provisioned_stdio_spec("discord").unwrap().executable_path().as_str(),
            &[],
            ApplicationAuthKind::ApiKey,
            vec![env_secret(
                "DISCORD_TOKEN",
                "Discord bot token",
                "Paste your Discord bot token",
                "Use a dedicated bot with only the guild permissions and channel access the agents need.",
            )],
            &[
                "Summarize unread support-forum threads that mention installation failures.",
                "Draft a release announcement for the community channel.",
                "List upcoming community events and identify missing owners.",
            ],
            "https://discord.com",
            "https://pasympa.github.io/discord-mcp/",
        ),
        oauth_entry(
            "google-calendar",
            "Google Calendar",
            "Schedule awareness and meeting coordination",
            "Google Calendar's remote MCP server can list calendars, inspect events, check availability, and manage meetings using Google account permissions.",
            "productivity",
            "Google",
            "📅",
            "#0ea5e9",
            "https://calendarmcp.googleapis.com/mcp/v1",
            &[
                "Find a 30-minute slot tomorrow when the platform team is available.",
                "Summarize today’s meetings that are relevant to the launch review.",
                "Create a reminder event for the migration freeze checkpoint.",
            ],
            "https://calendar.google.com",
            "https://developers.google.com/workspace/calendar/api/guides/configure-mcp-server",
        ),
        http_api_key_entry(
            "airtable",
            "Airtable",
            "Bases, records, interfaces, and lightweight workflows",
            "Airtable's MCP server connects agents to permitted bases for searching records, updating tables, analyzing data, and managing lightweight operational workflows.",
            "productivity",
            "Airtable",
            "🧮",
            "#f59e0b",
            "https://mcp.airtable.com/mcp",
            vec![bearer_header(
                "Airtable personal access token",
                "Paste an Airtable personal access token",
                "Scope the token to only the bases and record/schema permissions the agents need.",
            )],
            &[
                "Find customers in the rollout tracker who are waiting on the mobile beta.",
                "Add a row to the research intake table with today’s competitive findings.",
                "Summarize records in the launch checklist by owner and status.",
            ],
            "https://airtable.com",
            "https://airtable.com/developers/agents/mcp/getting-started",
        ),
        oauth_entry(
            "todoist",
            "Todoist",
            "Tasks, projects, and daily execution",
            "Todoist's hosted MCP server reads, creates, organizes, and updates tasks and projects after a browser OAuth connection.",
            "productivity",
            "Doist",
            "✅",
            "#ef4444",
            "https://ai.todoist.net/mcp",
            &[
                "Plan today’s highest-impact tasks around the release checklist.",
                "Create a follow-up task to verify the database migration on staging.",
                "Show overdue tasks that should be delegated or rescheduled.",
            ],
            "https://todoist.com",
            "https://developer.todoist.com/api/v1/todoist-mcp.md",
        ),
        oauth_entry(
            "figma",
            "Figma",
            "Design context, components, and canvas workflows",
            "Figma's hosted MCP server provides design-file context, component information, and canvas workflows to supported MCP clients after Figma sign-in.",
            "design",
            "Figma",
            "🎨",
            "#ec4899",
            "https://mcp.figma.com/mcp",
            &[
                "Inspect the droplet onboarding frame and summarize spacing, typography, and component states.",
                "Compare the approved empty-state design with the current implementation notes.",
                "Extract the exact copy and visual hierarchy for the mobile approval card.",
            ],
            "https://www.figma.com",
            "https://developers.figma.com/docs/figma-mcp-server/",
        ),
        http_api_key_entry(
            "stripe",
            "Stripe",
            "Payments APIs, docs, and financial operations",
            "Stripe's MCP server exposes Stripe API tools and documentation search using OAuth or an agent API key with account-scoped permissions.",
            "automation",
            "Stripe",
            "💳",
            "#635bff",
            "https://mcp.stripe.com",
            vec![bearer_header(
                "Stripe agent API key",
                "Paste a restricted Stripe agent key",
                "Prefer a restricted agent key with the minimum payment, billing, or read permissions required.",
            )],
            &[
                "Look up the current Stripe webhook signature verification steps.",
                "Summarize recent failed payments without exposing cardholder data.",
                "Draft a safe test plan for the new subscription upgrade flow.",
            ],
            "https://stripe.com",
            "https://docs.stripe.com/mcp",
        ),
        oauth_entry(
            "posthog",
            "PostHog",
            "Product analytics, flags, errors, and HogQL",
            "PostHog's hosted MCP server helps agents inspect analytics, feature flags, errors, support signals, and HogQL queries across US or EU regions.",
            "data_analytics",
            "PostHog",
            "🦔",
            "#f97316",
            "https://mcp.posthog.com/mcp",
            &[
                "Analyze activation funnel drop-off after the latest onboarding change.",
                "Inspect the feature flag rollout and list affected cohorts.",
                "Run a HogQL query for weekly retention by signup cohort.",
            ],
            "https://posthog.com",
            "https://posthog.com/docs/model-context-protocol",
        ),
        oauth_entry(
            "bigquery",
            "BigQuery",
            "Warehouse metadata and governed SQL analytics",
            "Google Cloud's BigQuery MCP server exposes dataset and table metadata plus governed analytics tools through Google Cloud permissions.",
            "data_analytics",
            "Google Cloud",
            "📊",
            "#4285f4",
            "https://bigquery.googleapis.com/mcp",
            &[
                "List datasets relevant to product analytics and describe their tables.",
                "Profile the events table before writing a retention query.",
                "Explain how to optimize a costly scheduled BigQuery query.",
            ],
            "https://cloud.google.com/bigquery",
            "https://docs.cloud.google.com/bigquery/docs/reference/mcp",
        ),
        stdio_entry(
            "brave-search",
            "Brave Search",
            "Independent web, news, image, and local search",
            "Brave's official search MCP server provides web search, news, images, videos, local results, and grounded answer capabilities through the Brave Search API.",
            "research",
            "Brave Software",
            "🦁",
            "#fb542b",
            provisioned_stdio_spec("brave-search").unwrap().executable_path().as_str(),
            &["--transport", "stdio"],
            ApplicationAuthKind::ApiKey,
            vec![env_secret(
                "BRAVE_API_KEY",
                "Brave Search API key",
                "Paste your Brave Search API key",
                "Use a Search plan key unless grounded Answers access is explicitly required.",
            )],
            &[
                "Research current best practices for MCP streamable HTTP authentication.",
                "Find recent release notes for the upstream framework before upgrading.",
                "Compare three credible sources about SQLite WAL busy-timeout behavior.",
            ],
            "https://brave.com/search/api/",
            "https://github.com/brave/brave-search-mcp-server/",
        ),
        http_api_key_entry(
            "firecrawl",
            "Firecrawl",
            "Web scraping, crawling, search, and extraction",
            "Firecrawl's hosted MCP server scrapes pages, searches the web, crawls sites, maps URLs, and extracts structured data for research and automation.",
            "research",
            "Firecrawl",
            "🔥",
            "#ea580c",
            "https://mcp.firecrawl.dev/v2/mcp",
            vec![bearer_header(
                "Firecrawl API key",
                "Paste your Firecrawl API key",
                "Use a key scoped to the workspace that should pay for crawl and extraction usage.",
            )],
            &[
                "Scrape the competitor changelog and summarize relevant MCP security updates.",
                "Map the documentation site before choosing pages for deep extraction.",
                "Extract structured pricing data from the approved public source.",
            ],
            "https://firecrawl.dev",
            "https://github.com/firecrawl/firecrawl-mcp-server",
        ),
        http_api_key_entry(
            "exa",
            "Exa",
            "Neural web search and research-grade fetching",
            "Exa's hosted MCP server provides web search, code search, page fetching, research agents, and Exa Connect tools.",
            "research",
            "Exa",
            "🔎",
            "#0f766e",
            "https://mcp.exa.ai/mcp",
            vec![ApplicationCredentialField {
                key: "x-api-key".into(),
                label: "Exa API key".into(),
                target: ApplicationCredentialTarget::Header,
                header_prefix: None,
                placeholder: "Paste your Exa API key".into(),
                required: true,
                help: Some("Create a key in the Exa dashboard; the key is sent as the x-api-key header.".into()),
            }],
            &[
                "Find high-quality recent sources about MCP authorization and summarize disagreements.",
                "Search for examples of DNS pinning in hardened HTTP clients.",
                "Research how competitor agent products expose per-application permissions.",
            ],
            "https://exa.ai",
            "https://exa.ai/docs/get-started/exa-mcp",
        ),
        http_api_key_entry(
            "apify",
            "Apify",
            "Thousands of scraping and automation actors",
            "Apify's official MCP server discovers and runs Actors for web scraping, data extraction, browser automation, monitoring, and marketplace tools.",
            "automation",
            "Apify",
            "🤖",
            "#22c55e",
            "https://mcp.apify.com",
            vec![bearer_header(
                "Apify API token",
                "Paste your Apify API token",
                "Create a token in Apify Console and use the least-capable workspace permissions available.",
            )],
            &[
                "Find an Actor that extracts public product reviews and compare its input schema.",
                "Run the approved sitemap extraction Actor and summarize the structured output.",
                "Inspect the last Actor run failure before retrying with narrower input.",
            ],
            "https://apify.com",
            "https://docs.apify.com/mcp",
        ),
        http_api_key_entry(
            "obsidian",
            "Obsidian",
            "Local vault notes through the REST plugin",
            "The Obsidian Local REST API plugin's built-in MCP server exposes live vault notes, search, metadata, and commands on loopback with bearer authentication.",
            "documents",
            "Obsidian Local REST API",
            "🪶",
            "#7c3aed",
            "http://127.0.0.1:27123/mcp/",
            vec![bearer_header(
                "Obsidian Local REST API key",
                "Paste the plugin-generated API key",
                "Copy the key from Obsidian Settings → Community Plugins → Local REST API. Prefer the plain loopback endpoint only on a trusted machine.",
            )],
            &[
                "Search my vault for notes about MCP gateway design and summarize open questions.",
                "Append today’s architecture decision to the correct engineering note.",
                "Find todos in project notes that are due this week.",
            ],
            "https://obsidian.md",
            "https://github.com/coddingtonbear/obsidian-local-rest-api",
        ),
    ]
}

pub async fn builtin_application_catalog_with_availability() -> Vec<ApplicationCatalogEntry> {
    let mut catalog = builtin_application_catalog();
    let host = crate::mcp_provisioned::probe_stdio_host().await;
    for entry in &mut catalog {
        if let Some(spec) = provisioned_stdio_spec(&entry.slug) {
            entry.stdio_availability = Some(crate::mcp_provisioned::stdio_availability_with_host(
                spec, &host,
            ));
        }
    }
    catalog
}

pub fn find_catalog_application(slug: &str) -> Option<ApplicationCatalogEntry> {
    builtin_application_catalog()
        .into_iter()
        .find(|entry| entry.slug == slug)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::validate_http_endpoint_url;
    use std::collections::BTreeSet;

    #[test]
    fn catalog_contains_exactly_25_unique_real_applications_across_expected_categories() {
        let catalog = builtin_application_catalog();
        assert_eq!(catalog.len(), 25);
        let slugs = catalog
            .iter()
            .map(|entry| entry.slug.as_str())
            .collect::<BTreeSet<_>>();
        assert_eq!(slugs.len(), 25);
        for expected in [
            "github",
            "linear",
            "sentry",
            "supabase",
            "cloudflare",
            "vercel",
            "context7",
            "playwright",
            "postgresql",
            "atlassian",
            "notion",
            "slack",
            "discord",
            "google-calendar",
            "airtable",
            "todoist",
            "figma",
            "stripe",
            "posthog",
            "bigquery",
            "brave-search",
            "firecrawl",
            "exa",
            "apify",
            "obsidian",
        ] {
            assert!(slugs.contains(expected), "missing catalog app {expected}");
        }
        let categories = catalog
            .iter()
            .map(|entry| entry.category.as_str())
            .collect::<BTreeSet<_>>();
        for expected in [
            "coding",
            "productivity",
            "design",
            "data_analytics",
            "research",
            "automation",
            "documents",
        ] {
            assert!(categories.contains(expected), "missing category {expected}");
        }
    }

    #[test]
    fn catalog_entries_have_coherent_transport_credentials_prompts_and_no_secret_material() {
        for entry in builtin_application_catalog() {
            assert!(
                !entry.name.trim().is_empty(),
                "empty name for {}",
                entry.slug
            );
            assert!(
                entry.prompts.len() >= 2,
                "{} must include at least two starter prompts",
                entry.slug
            );
            match entry.transport {
                ApplicationTransport::Http => {
                    let url = entry
                        .default_url
                        .as_deref()
                        .unwrap_or_else(|| panic!("{} missing URL", entry.slug));
                    validate_http_endpoint_url(url).unwrap_or_else(|err| {
                        panic!("{} invalid catalog URL {url}: {err}", entry.slug)
                    });
                    assert!(
                        entry.default_command.is_none(),
                        "{} has both URL and command",
                        entry.slug
                    );
                }
                ApplicationTransport::Stdio => {
                    assert!(
                        entry
                            .default_command
                            .as_deref()
                            .is_some_and(|command| !command.trim().is_empty()),
                        "{} missing stdio command",
                        entry.slug
                    );
                    assert!(
                        entry.default_url.is_none(),
                        "{} has both URL and command",
                        entry.slug
                    );
                }
            }
            if entry.auth_kind == ApplicationAuthKind::OAuthLink {
                assert!(entry.credential_fields.iter().any(|field| {
                    field.key == "Authorization"
                        && field.header_prefix.as_deref() == Some("Bearer ")
                }));
            }
            for field in &entry.credential_fields {
                assert!(!field.key.trim().is_empty());
                assert!(!field.label.trim().is_empty());
                assert!(!field.placeholder.trim().is_empty());
                match field.target {
                    ApplicationCredentialTarget::Header => {
                        assert!(entry.transport == ApplicationTransport::Http);
                    }
                    ApplicationCredentialTarget::Env => {
                        assert!(entry.transport == ApplicationTransport::Stdio);
                    }
                }
            }
            let serialized = serde_json::to_string(&entry).unwrap();
            for obvious in ["ghp_", "github_pat_", "sk-", "AKIA", "xoxb-", "fc-"] {
                assert!(
                    !serialized.contains(obvious),
                    "catalog entry {} contains secret-like literal {obvious}",
                    entry.slug
                );
            }
        }
    }

    #[test]
    fn builtin_stdio_entries_use_exact_provisioned_npm_bins_never_npx() {
        for slug in ["playwright", "postgresql", "discord", "brave-search"] {
            let entry = find_catalog_application(slug).unwrap();
            let spec = provisioned_stdio_spec(slug).unwrap();
            assert_eq!(
                entry.default_command.as_deref(),
                Some(spec.executable_path().as_str())
            );
            assert!(!entry
                .default_args
                .iter()
                .any(|arg| arg == "-y" || arg.contains("@0.") || arg.contains("@2.")));
            let provisioning = entry.stdio_provisioning.as_ref().unwrap();
            assert_eq!(provisioning.npm_package, spec.npm_package);
            assert_eq!(provisioning.npm_version, spec.npm_version);
            assert_eq!(provisioning.npm_bin_name, spec.npm_bin_name);
            assert_eq!(provisioning.npm_bin_path, spec.npm_bin_path);
            assert_eq!(provisioning.executable_path, spec.executable_path());
            assert_eq!(provisioning.minimum_node_version, "22.0.0");
            assert!(provisioning.provision_command.contains("--app "));
            assert!(provisioning.provision_command.contains(slug));
        }
        assert_eq!(
            find_catalog_application("postgresql").unwrap().default_args,
            ["run"]
        );
        assert_eq!(
            find_catalog_application("brave-search")
                .unwrap()
                .default_args,
            ["--transport", "stdio"]
        );
    }

    #[test]
    fn find_catalog_application_is_exact_and_returns_none_for_unknown_slugs() {
        let github = find_catalog_application("github").expect("github entry");
        assert_eq!(github.name, "GitHub");
        assert!(find_catalog_application("git").is_none());
        assert!(find_catalog_application("GitHub").is_none());
        assert!(find_catalog_application("does-not-exist").is_none());
    }
}
