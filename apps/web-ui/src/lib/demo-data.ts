import type {
  AccessPolicy,
  Agent,
  ApplicationCatalogEntry,
  ApplicationCredentialField,
  ApplicationToolSummary,
  AttentionItem,
  InstalledApplication,
  ConnectDeviceDto,
  CreateAgentRequest,
  ConnectPairingSessionDto,
  ContextPackRequest,
  ContextPackResultDto,
  CreateMissionRequest,
  CreatePlaybookRequest,
  CreateProjectRequest,
  DelegatedTask,
  ExternalChatGroupRecord,
  ExternalChatMessageRecord,
  ForgePrGuideDto,
  ForgePrSummaryDto,
  KnowledgeDirectiveDto,
  KnowledgeScanResultDto,
  LineChannelRecord,
  MissionSummaryDto,
  PlaybookSummaryDto,
  PendingChannelActionRecord,
  ProjectAgentAssignment,
  ProjectSummary,
  ProviderCapability,
  QuotaCostsResponse,
  QuotaLimitsResponse,
  RouterDecisionDto,
  RouterRouteRequest,
  SandboxCapabilitiesDto,
  SuiDropletConfig,
  Thread,
  ThreadMessage,
} from '../types/protocol';
import { crockfordBase32Code, isoNow, uid } from './utils';
import { groupPairingCode, PAIRING_CODE_LENGTH } from './wire';

function minutesAgo(minutes: number): string {
  return new Date(Date.now() - minutes * 60_000).toISOString();
}

function secondsAgo(seconds: number): string {
  return new Date(Date.now() - seconds * 1000).toISOString();
}

function minutesFromNow(minutes: number): string {
  return new Date(Date.now() + minutes * 60_000).toISOString();
}

/** A new droplet is pure water and two eyes. Props and particles are opt-in from the Studio. */
export const defaultDroplet: SuiDropletConfig = {
  shape: 'classic_tear',
  material: 'aqua_glass',
  primary_color: '#46B8FA',
  core_glow_color: '#BFF3FF',
  accent_color: '#1D8FE8',
  particles: 'none',
  resting_expression: 'cheerful',
  headgear: 'none',
  eyewear: 'none',
};

function policy(access: AccessPolicy = 'ASK_FIRST') {
  return {
    max_concurrent_children: 4,
    allowed_providers: ['claude-code', 'codex', 'gemini', 'opencode', 'mock'],
    permission_ceiling: access,
    enforce_cross_provider_review: true,
    strategy: 'DELEGATE_FIRST' as const,
    max_child_summary_chars: 1_200,
  };
}

function makeAgent(input: {
  id: string;
  name: string;
  role: string;
  executionRole?: Agent['execution_role'];
  status: Agent['status'];
  config: Partial<SuiDropletConfig>;
  provider: string;
  model: string;
  access?: AccessPolicy;
  instructions: string;
}): Agent {
  const now = isoNow();
  return {
    id: input.id,
    name: input.name,
    role_title: input.role,
    execution_role: input.executionRole ?? 'SPECIALIST',
    workspace_path: `/workspace/opensui/${input.name.toLowerCase()}`,
    standing_instructions: input.instructions,
    status: input.status,
    droplet_config: { ...defaultDroplet, ...input.config },
    primary_provider: input.provider,
    primary_model: input.model,
    reasoning_effort: 'high',
    backup_models: [
      { provider: 'codex', model: 'gpt-5-codex', reasoning_effort: 'high' },
      { provider: 'gemini', model: 'gemini-2.5-pro', reasoning_effort: 'medium' },
    ],
    delegation_policy: policy(input.access ?? 'ASK_FIRST'),
    access_policy: input.access ?? 'ASK_FIRST',
    busy_message_mode: 'QUEUE',
    handoff_token_cap: 16_000,
    auto_compact_threshold_pct: 75,
    hidden_at: null,
    created_at: minutesAgo(4320),
    updated_at: now,
  };
}

function makeThread(input: {
  id: string;
  agentId: string;
  title: string;
  parent?: string | null;
  relationship?: Thread['relationship_to_parent'];
  workState?: Thread['work_state'];
  provider: string;
  model: string;
  used: number;
  limit?: number;
  branch?: string | null;
}): Thread {
  const now = isoNow();
  return {
    id: input.id,
    agent_id: input.agentId,
    project_id: 'proj_parity',
    parent_thread_id: input.parent ?? null,
    relationship_to_parent: input.relationship ?? 'root',
    title: input.title,
    work_state: input.workState ?? 'idle',
    runtime_instructions_profile: input.relationship === 'subagent' ? 'worker' : 'orchestrator',
    permission_ceiling: 'AUTONOMOUS_PR',
    provider: input.provider,
    model: input.model,
    reasoning_effort: 'high',
    provider_session_id: `sess_${input.id}`,
    session_epoch: 3,
    repo_path: '/workspace/opensui-mobile',
    worktree_path: input.branch ? `/workspace/worktrees/${input.branch}` : '/workspace/opensui-mobile',
    worktree_branch: input.branch ?? null,
    context_tokens_used: input.used,
    context_tokens_limit: input.limit ?? 200_000,
    last_user_activity_at: minutesAgo(9),
    last_turn_activity_at: minutesAgo(2),
    last_background_wakeup_at: minutesAgo(4),
    rate_limit_reset_at: null,
    settled_at: null,
    created_at: minutesAgo(140),
    updated_at: now,
  };
}

function msg(input: {
  id: string;
  threadId: string;
  seq: number;
  role: ThreadMessage['role'];
  createdBy?: ThreadMessage['created_by'];
  content: string;
  metadata?: unknown;
  createdAt?: string;
}): ThreadMessage {
  return {
    id: input.id,
    thread_id: input.threadId,
    seq: input.seq,
    session_epoch: 3,
    role: input.role,
    created_by: input.createdBy ?? (input.role === 'user' ? 'user' : 'agent'),
    content: input.content,
    metadata: input.metadata ?? {},
    created_at: input.createdAt ?? minutesAgo(Math.max(1, 30 - input.seq)),
  };
}

export function createDemoMissions(): MissionSummaryDto[] {
  return [
    {
      id: 'mission_parity',
      title: 'iOS ➔ Android Parity Matrix',
      mode: 'PARITY_SYNC',
      status: 'EXECUTING',
      progress_pct: 58,
      active_items: 12,
      completed_items: 27,
      blocked_items: 1,
      updated_at: minutesAgo(2),
    },
    {
      id: 'mission_openSUI_wave2',
      title: 'OpenSUI Wave 2 Control Plane',
      mode: 'GREENFIELD_BUILD',
      status: 'VERIFYING',
      progress_pct: 74,
      active_items: 5,
      completed_items: 18,
      blocked_items: 0,
      updated_at: minutesAgo(6),
    },
    {
      id: 'mission_quiet_watch',
      title: 'Quiet Repository Watchtower',
      mode: 'PR_WATCH',
      status: 'WATCHING',
      progress_pct: 91,
      active_items: 2,
      completed_items: 44,
      blocked_items: 0,
      updated_at: minutesAgo(11),
    },
  ];
}


export function demoApplicationHeaderPrefixes(fields: ApplicationCredentialField[]): Record<string, string> {
  return Object.fromEntries(fields.filter((field) => field.target === 'header').map((field) => [field.key, field.header_prefix ?? '']));
}

export function createDemoApplicationCatalog(): ApplicationCatalogEntry[] {
  const stdioProvisioning = (slug: string, npmPackage: string, version: string, binName: string, binPath: string) => {
    const installDir = `/usr/local/lib/opensui/mcp/${slug}/${version}`;
    return {
      npm_package: npmPackage,
      npm_version: version,
      npm_bin_name: binName,
      npm_bin_path: binPath,
      install_root: '/usr/local/lib/opensui/mcp',
      install_dir: installDir,
      executable_path: `${installDir}/node_modules/${npmPackage}/${binPath}`,
      minimum_node_version: '22.0.0',
      provision_command: `sudo sh scripts/provision-mcp-stdio.sh --app ${slug}`,
    };
  };
  const accessToken: ApplicationCredentialField = {
    key: 'Authorization',
    label: 'Access token',
    target: 'header',
    header_prefix: 'Bearer ',
    placeholder: 'Paste a provider-issued access token',
    required: true,
    help: 'Use a token issued for this MCP server.',
  };
  return [
  {
    "slug": "github",
    "name": "GitHub",
    "tagline": "Issues, PRs, code search, and repository automation",
    "description": "GitHub's hosted MCP server for reading repositories, triaging issues, reviewing pull requests, and coordinating development work.",
    "category": "coding",
    "creator_name": "GitHub",
    "icon_emoji": "🐙",
    "icon_color": "#6e56cf",
    "transport": "http",
    "default_url": "https://api.githubcopilot.com/mcp/",
    "default_command": null,
    "default_args": [],
    "auth_kind": "api_key",
    "credential_fields": [
      {
        "key": "Authorization",
        "label": "GitHub personal access token",
        "target": "header",
        "header_prefix": "Bearer ",
        "placeholder": "Paste a fine-grained GitHub token",
        "required": true,
        "help": "Use a least-privilege fine-grained token scoped only to the repositories agents need."
      }
    ],
    "prompts": [
      {
        "id": "github-prompt-1",
        "text": "Summarize the open pull requests that need my review."
      },
      {
        "id": "github-prompt-2",
        "text": "Find the issue about the login regression and draft a implementation plan."
      },
      {
        "id": "github-prompt-3",
        "text": "Compare the latest CI failure with the most recent passing commit."
      }
    ],
    "website_url": "https://github.com",
    "docs_url": "https://github.com/github/github-mcp-server"
  },
  {
    "slug": "linear",
    "name": "Linear",
    "tagline": "Issue tracking and product execution",
    "description": "Linear's authenticated remote MCP server for searching, creating, updating, and triaging issues, projects, cycles, and documents.",
    "category": "productivity",
    "creator_name": "Linear",
    "icon_emoji": "📐",
    "icon_color": "#5e6ad2",
    "transport": "http",
    "default_url": "https://mcp.linear.app/mcp",
    "default_command": null,
    "default_args": [],
    "auth_kind": "oauth_link",
    "credential_fields": [{ ...accessToken }],
    "prompts": [
      {
        "id": "linear-prompt-1",
        "text": "Show my highest-priority open Linear issues for this week."
      },
      {
        "id": "linear-prompt-2",
        "text": "Create a bug issue for the intermittent checkout failure with reproduction steps."
      },
      {
        "id": "linear-prompt-3",
        "text": "Summarize blockers across the current cycle."
      }
    ],
    "website_url": "https://linear.app",
    "docs_url": "https://linear.app/docs/mcp"
  },
  {
    "slug": "sentry",
    "name": "Sentry",
    "tagline": "Errors, traces, and release health",
    "description": "Sentry's hosted MCP server for investigating production errors, analyzing performance traces, triaging issues, and searching Sentry documentation.",
    "category": "coding",
    "creator_name": "Sentry",
    "icon_emoji": "🚨",
    "icon_color": "#f43f5e",
    "transport": "http",
    "default_url": "https://mcp.sentry.dev/mcp",
    "default_command": null,
    "default_args": [],
    "auth_kind": "oauth_link",
    "credential_fields": [{ ...accessToken }],
    "prompts": [
      {
        "id": "sentry-prompt-1",
        "text": "Find the most frequent production error in the last 24 hours and explain the stack trace."
      },
      {
        "id": "sentry-prompt-2",
        "text": "Compare release health before and after the latest deploy."
      },
      {
        "id": "sentry-prompt-3",
        "text": "List unresolved issues affecting checkout and suggest the next fix."
      }
    ],
    "website_url": "https://sentry.io",
    "docs_url": "https://mcp.sentry.dev/"
  },
  {
    "slug": "supabase",
    "name": "Supabase",
    "tagline": "Postgres projects, edge functions, and schema help",
    "description": "Supabase's hosted MCP server for inspecting projects, querying database metadata, reading docs, and managing development resources with account-scoped permissions.",
    "category": "coding",
    "creator_name": "Supabase",
    "icon_emoji": "⚡",
    "icon_color": "#3ecf8e",
    "transport": "http",
    "default_url": "https://mcp.supabase.com/mcp",
    "default_command": null,
    "default_args": [],
    "auth_kind": "oauth_link",
    "credential_fields": [{ ...accessToken }],
    "prompts": [
      {
        "id": "supabase-prompt-1",
        "text": "Inspect the schema for the orders table and suggest a safe migration."
      },
      {
        "id": "supabase-prompt-2",
        "text": "Explain why this Supabase query is slow and propose indexes."
      },
      {
        "id": "supabase-prompt-3",
        "text": "Find the relevant Supabase docs for row-level security policies."
      }
    ],
    "website_url": "https://supabase.com",
    "docs_url": "https://supabase.com/docs/guides/ai-tools/mcp"
  },
  {
    "slug": "cloudflare",
    "name": "Cloudflare",
    "tagline": "Workers, DNS, R2, Zero Trust, and docs",
    "description": "Cloudflare's managed MCP server exposes the Cloudflare API and developer documentation through a compact search-and-execute interface.",
    "category": "coding",
    "creator_name": "Cloudflare",
    "icon_emoji": "☁️",
    "icon_color": "#f97316",
    "transport": "http",
    "default_url": "https://mcp.cloudflare.com/mcp",
    "default_command": null,
    "default_args": [],
    "auth_kind": "oauth_link",
    "credential_fields": [{ ...accessToken }],
    "prompts": [
      {
        "id": "cloudflare-prompt-1",
        "text": "List recent Workers deployment failures and inspect the relevant logs."
      },
      {
        "id": "cloudflare-prompt-2",
        "text": "Find the Cloudflare documentation for durable object migrations."
      },
      {
        "id": "cloudflare-prompt-3",
        "text": "Audit the DNS records for the staging domain before release."
      }
    ],
    "website_url": "https://cloudflare.com",
    "docs_url": "https://developers.cloudflare.com/agents/model-context-protocol/cloudflare/servers-for-cloudflare/"
  },
  {
    "slug": "vercel",
    "name": "Vercel",
    "tagline": "Projects, deployments, logs, and web analytics",
    "description": "Vercel's official remote MCP server for navigating documentation, managing projects and deployments, inspecting logs, and querying analytics.",
    "category": "coding",
    "creator_name": "Vercel",
    "icon_emoji": "▲",
    "icon_color": "#111827",
    "transport": "http",
    "default_url": "https://mcp.vercel.com",
    "default_command": null,
    "default_args": [],
    "auth_kind": "oauth_link",
    "credential_fields": [{ ...accessToken }],
    "prompts": [
      {
        "id": "vercel-prompt-1",
        "text": "Explain why the latest preview deployment failed."
      },
      {
        "id": "vercel-prompt-2",
        "text": "List production deployments from this week and flag risky changes."
      },
      {
        "id": "vercel-prompt-3",
        "text": "Find the Vercel documentation for rolling back a deployment."
      }
    ],
    "website_url": "https://vercel.com",
    "docs_url": "https://vercel.com/docs/agent-resources/vercel-mcp"
  },
  {
    "slug": "context7",
    "name": "Context7",
    "tagline": "Fresh library documentation in context",
    "description": "Upstash Context7 provides current, version-specific library documentation and code examples through a hosted MCP endpoint or local stdio server.",
    "category": "coding",
    "creator_name": "Upstash",
    "icon_emoji": "📚",
    "icon_color": "#8b5cf6",
    "transport": "http",
    "default_url": "https://mcp.context7.com/mcp",
    "default_command": null,
    "default_args": [],
    "auth_kind": "api_key",
    "credential_fields": [
      {
        "key": "Authorization",
        "label": "Context7 API key",
        "target": "header",
        "header_prefix": "Bearer ",
        "placeholder": "Paste your Context7 API key",
        "required": true,
        "help": "Create a key in the Context7 dashboard; store it in the vault, never in project config."
      }
    ],
    "prompts": [
      {
        "id": "context7-prompt-1",
        "text": "Look up the current React Three Fiber API for adaptive rendering."
      },
      {
        "id": "context7-prompt-2",
        "text": "Find examples for the latest Stripe webhook signature verification."
      },
      {
        "id": "context7-prompt-3",
        "text": "Compare the current Tokio timeout and interval APIs before editing the runtime loop."
      }
    ],
    "website_url": "https://context7.com",
    "docs_url": "https://context7.com/docs/resources/all-clients"
  },
  {
    "slug": "playwright",
    "name": "Playwright",
    "tagline": "Deterministic browser automation",
    "description": "Microsoft's Playwright MCP server drives real browsers through structured accessibility snapshots for verification, reproduction, and end-to-end automation.",
    "category": "automation",
    "creator_name": "Microsoft",
    "icon_emoji": "🎭",
    "icon_color": "#16a34a",
    "transport": "stdio",
    "default_url": null,
    "default_command": "/usr/local/lib/opensui/mcp/playwright/0.0.86/node_modules/@playwright/mcp/cli.js",
    "default_args": [],
    "stdio_provisioning": stdioProvisioning('playwright', '@playwright/mcp', '0.0.86', 'playwright-mcp', 'cli.js'),
    "auth_kind": "local",
    "credential_fields": [],
    "prompts": [
      {
        "id": "playwright-prompt-1",
        "text": "Open the local preview, reproduce the broken checkout flow, and report the exact failing step."
      },
      {
        "id": "playwright-prompt-2",
        "text": "Verify that the new mobile navigation can be used with keyboard controls."
      },
      {
        "id": "playwright-prompt-3",
        "text": "Capture the console errors produced when the settings page loads."
      }
    ],
    "website_url": "https://playwright.dev",
    "docs_url": "https://playwright.dev/docs/getting-started-mcp"
  },
  {
    "slug": "postgresql",
    "name": "PostgreSQL",
    "tagline": "Schema inspection, SQL generation, and query analysis",
    "description": "Microsoft's PostgreSQL MCP server connects agents to saved PostgreSQL profiles for schema design, analytics, performance diagnosis, and safe query workflows.",
    "category": "data_analytics",
    "creator_name": "Microsoft",
    "icon_emoji": "🐘",
    "icon_color": "#336791",
    "transport": "stdio",
    "default_url": null,
    "default_command": "/usr/local/lib/opensui/mcp/postgresql/0.3.1/node_modules/@microsoft/postgres-mcp/bin/postgres-mcp.js",
    "default_args": [
      "run"
    ],
    "stdio_provisioning": stdioProvisioning('postgresql', '@microsoft/postgres-mcp', '0.3.1', 'postgres-mcp', 'bin/postgres-mcp.js'),
    "auth_kind": "api_key",
    "credential_fields": [
      {
        "key": "POSTGRES_MCP_CONNECTION_STRING",
        "label": "PostgreSQL connection string",
        "target": "env",
        "header_prefix": null,
        "placeholder": "postgres://user:password@host:5432/database",
        "required": true,
        "help": "Use a least-privilege read-only role whenever possible; writes should require an explicit operator choice."
      }
    ],
    "prompts": [
      {
        "id": "postgresql-prompt-1",
        "text": "Inspect the database schema and propose the safest migration for the new applications table."
      },
      {
        "id": "postgresql-prompt-2",
        "text": "Explain the slow query plan and recommend indexes without changing data."
      },
      {
        "id": "postgresql-prompt-3",
        "text": "Generate a read-only SQL query for weekly active projects."
      }
    ],
    "website_url": "https://www.postgresql.org",
    "docs_url": "https://github.com/microsoft/postgres-mcp"
  },
  {
    "slug": "atlassian",
    "name": "Atlassian",
    "tagline": "Jira, Confluence, and Teamwork Graph context",
    "description": "Atlassian's remote MCP server connects agents to Jira work items, Confluence knowledge, and cross-product teamwork context using Atlassian account permissions.",
    "category": "productivity",
    "creator_name": "Atlassian",
    "icon_emoji": "🔷",
    "icon_color": "#2563eb",
    "transport": "http",
    "default_url": "https://mcp.atlassian.com/v2/mcp",
    "default_command": null,
    "default_args": [],
    "auth_kind": "oauth_link",
    "credential_fields": [{ ...accessToken }],
    "prompts": [
      {
        "id": "atlassian-prompt-1",
        "text": "Summarize the Jira issues blocking the mobile release."
      },
      {
        "id": "atlassian-prompt-2",
        "text": "Find the Confluence runbook for production database failover."
      },
      {
        "id": "atlassian-prompt-3",
        "text": "Draft a Jira comment with the verified root cause and remediation plan."
      }
    ],
    "website_url": "https://www.atlassian.com",
    "docs_url": "https://support.atlassian.com/atlassian-ai-gateway/docs/get-started-with-the-atlassian-remote-mcp-server/"
  },
  {
    "slug": "notion",
    "name": "Notion",
    "tagline": "Workspace search, docs, and knowledge capture",
    "description": "Notion's hosted MCP server searches and updates workspace pages, databases, and documentation while respecting Notion workspace permissions.",
    "category": "documents",
    "creator_name": "Notion",
    "icon_emoji": "📝",
    "icon_color": "#737373",
    "transport": "http",
    "default_url": "https://mcp.notion.com/mcp",
    "default_command": null,
    "default_args": [],
    "auth_kind": "oauth_link",
    "credential_fields": [{ ...accessToken }],
    "prompts": [
      {
        "id": "notion-prompt-1",
        "text": "Find the launch checklist and summarize unfinished owner actions."
      },
      {
        "id": "notion-prompt-2",
        "text": "Create a decision record for the selected MCP gateway design."
      },
      {
        "id": "notion-prompt-3",
        "text": "Search product specs mentioning per-agent application access control."
      }
    ],
    "website_url": "https://www.notion.com",
    "docs_url": "https://developers.notion.com/guides/mcp/get-started-with-mcp"
  },
  {
    "slug": "slack",
    "name": "Slack",
    "tagline": "Channel context, messaging, and team coordination",
    "description": "Slack's remote MCP server lets approved agents read channel context and coordinate messages inside workspaces where the integration is allowed.",
    "category": "productivity",
    "creator_name": "Slack Technologies",
    "icon_emoji": "💬",
    "icon_color": "#7c3aed",
    "transport": "http",
    "default_url": "https://mcp.slack.com/mcp",
    "default_command": null,
    "default_args": [],
    "auth_kind": "oauth_link",
    "credential_fields": [{ ...accessToken }],
    "prompts": [
      {
        "id": "slack-prompt-1",
        "text": "Summarize the incident channel since the last deploy without reposting secrets."
      },
      {
        "id": "slack-prompt-2",
        "text": "Draft a concise status update for the engineering channel."
      },
      {
        "id": "slack-prompt-3",
        "text": "Find the discussion that decided the migration freeze date."
      }
    ],
    "website_url": "https://slack.com",
    "docs_url": "https://docs.slack.dev/ai/slack-mcp-server/connect-to-harnesses/"
  },
  {
    "slug": "discord",
    "name": "Discord",
    "tagline": "Community channels, moderation, and events",
    "description": "A community-maintained Discord MCP server that connects your own Discord bot to channels, messages, moderation, roles, forums, webhooks, and events.",
    "category": "productivity",
    "creator_name": "PaSympa",
    "icon_emoji": "🎮",
    "icon_color": "#5865f2",
    "transport": "stdio",
    "default_url": null,
    "default_command": "/usr/local/lib/opensui/mcp/discord/2.6.2/node_modules/@pasympa/discord-mcp/dist/index.js",
    "default_args": [],
    "stdio_provisioning": stdioProvisioning('discord', '@pasympa/discord-mcp', '2.6.2', 'discord-mcp', 'dist/index.js'),
    "auth_kind": "api_key",
    "credential_fields": [
      {
        "key": "DISCORD_TOKEN",
        "label": "Discord bot token",
        "target": "env",
        "header_prefix": null,
        "placeholder": "Paste your Discord bot token",
        "required": true,
        "help": "Use a dedicated bot with only the guild permissions and channel access the agents need."
      }
    ],
    "prompts": [
      {
        "id": "discord-prompt-1",
        "text": "Summarize unread support-forum threads that mention installation failures."
      },
      {
        "id": "discord-prompt-2",
        "text": "Draft a release announcement for the community channel."
      },
      {
        "id": "discord-prompt-3",
        "text": "List upcoming community events and identify missing owners."
      }
    ],
    "website_url": "https://discord.com",
    "docs_url": "https://pasympa.github.io/discord-mcp/"
  },
  {
    "slug": "google-calendar",
    "name": "Google Calendar",
    "tagline": "Schedule awareness and meeting coordination",
    "description": "Google Calendar's remote MCP server can list calendars, inspect events, check availability, and manage meetings using Google account permissions.",
    "category": "productivity",
    "creator_name": "Google",
    "icon_emoji": "📅",
    "icon_color": "#0ea5e9",
    "transport": "http",
    "default_url": "https://calendarmcp.googleapis.com/mcp/v1",
    "default_command": null,
    "default_args": [],
    "auth_kind": "oauth_link",
    "credential_fields": [{ ...accessToken }],
    "prompts": [
      {
        "id": "google-calendar-prompt-1",
        "text": "Find a 30-minute slot tomorrow when the platform team is available."
      },
      {
        "id": "google-calendar-prompt-2",
        "text": "Summarize today’s meetings that are relevant to the launch review."
      },
      {
        "id": "google-calendar-prompt-3",
        "text": "Create a reminder event for the migration freeze checkpoint."
      }
    ],
    "website_url": "https://calendar.google.com",
    "docs_url": "https://developers.google.com/workspace/calendar/api/guides/configure-mcp-server"
  },
  {
    "slug": "airtable",
    "name": "Airtable",
    "tagline": "Bases, records, interfaces, and lightweight workflows",
    "description": "Airtable's MCP server connects agents to permitted bases for searching records, updating tables, analyzing data, and managing lightweight operational workflows.",
    "category": "productivity",
    "creator_name": "Airtable",
    "icon_emoji": "🧮",
    "icon_color": "#f59e0b",
    "transport": "http",
    "default_url": "https://mcp.airtable.com/mcp",
    "default_command": null,
    "default_args": [],
    "auth_kind": "api_key",
    "credential_fields": [
      {
        "key": "Authorization",
        "label": "Airtable personal access token",
        "target": "header",
        "header_prefix": "Bearer ",
        "placeholder": "Paste an Airtable personal access token",
        "required": true,
        "help": "Scope the token to only the bases and record/schema permissions the agents need."
      }
    ],
    "prompts": [
      {
        "id": "airtable-prompt-1",
        "text": "Find customers in the rollout tracker who are waiting on the mobile beta."
      },
      {
        "id": "airtable-prompt-2",
        "text": "Add a row to the research intake table with today’s competitive findings."
      },
      {
        "id": "airtable-prompt-3",
        "text": "Summarize records in the launch checklist by owner and status."
      }
    ],
    "website_url": "https://airtable.com",
    "docs_url": "https://airtable.com/developers/agents/mcp/getting-started"
  },
  {
    "slug": "todoist",
    "name": "Todoist",
    "tagline": "Tasks, projects, and daily execution",
    "description": "Todoist's hosted MCP server reads, creates, organizes, and updates tasks and projects after a browser OAuth connection.",
    "category": "productivity",
    "creator_name": "Doist",
    "icon_emoji": "✅",
    "icon_color": "#ef4444",
    "transport": "http",
    "default_url": "https://ai.todoist.net/mcp",
    "default_command": null,
    "default_args": [],
    "auth_kind": "oauth_link",
    "credential_fields": [{ ...accessToken }],
    "prompts": [
      {
        "id": "todoist-prompt-1",
        "text": "Plan today’s highest-impact tasks around the release checklist."
      },
      {
        "id": "todoist-prompt-2",
        "text": "Create a follow-up task to verify the database migration on staging."
      },
      {
        "id": "todoist-prompt-3",
        "text": "Show overdue tasks that should be delegated or rescheduled."
      }
    ],
    "website_url": "https://todoist.com",
    "docs_url": "https://developer.todoist.com/api/v1/todoist-mcp.md"
  },
  {
    "slug": "figma",
    "name": "Figma",
    "tagline": "Design context, components, and canvas workflows",
    "description": "Figma's hosted MCP server provides design-file context, component information, and canvas workflows to supported MCP clients after Figma sign-in.",
    "category": "design",
    "creator_name": "Figma",
    "icon_emoji": "🎨",
    "icon_color": "#ec4899",
    "transport": "http",
    "default_url": "https://mcp.figma.com/mcp",
    "default_command": null,
    "default_args": [],
    "auth_kind": "oauth_link",
    "credential_fields": [{ ...accessToken }],
    "prompts": [
      {
        "id": "figma-prompt-1",
        "text": "Inspect the droplet onboarding frame and summarize spacing, typography, and component states."
      },
      {
        "id": "figma-prompt-2",
        "text": "Compare the approved empty-state design with the current implementation notes."
      },
      {
        "id": "figma-prompt-3",
        "text": "Extract the exact copy and visual hierarchy for the mobile approval card."
      }
    ],
    "website_url": "https://www.figma.com",
    "docs_url": "https://developers.figma.com/docs/figma-mcp-server/"
  },
  {
    "slug": "stripe",
    "name": "Stripe",
    "tagline": "Payments APIs, docs, and financial operations",
    "description": "Stripe's MCP server exposes Stripe API tools and documentation search using OAuth or an agent API key with account-scoped permissions.",
    "category": "automation",
    "creator_name": "Stripe",
    "icon_emoji": "💳",
    "icon_color": "#635bff",
    "transport": "http",
    "default_url": "https://mcp.stripe.com",
    "default_command": null,
    "default_args": [],
    "auth_kind": "api_key",
    "credential_fields": [
      {
        "key": "Authorization",
        "label": "Stripe agent API key",
        "target": "header",
        "header_prefix": "Bearer ",
        "placeholder": "Paste a restricted Stripe agent key",
        "required": true,
        "help": "Prefer a restricted agent key with the minimum payment, billing, or read permissions required."
      }
    ],
    "prompts": [
      {
        "id": "stripe-prompt-1",
        "text": "Look up the current Stripe webhook signature verification steps."
      },
      {
        "id": "stripe-prompt-2",
        "text": "Summarize recent failed payments without exposing cardholder data."
      },
      {
        "id": "stripe-prompt-3",
        "text": "Draft a safe test plan for the new subscription upgrade flow."
      }
    ],
    "website_url": "https://stripe.com",
    "docs_url": "https://docs.stripe.com/mcp"
  },
  {
    "slug": "posthog",
    "name": "PostHog",
    "tagline": "Product analytics, flags, errors, and HogQL",
    "description": "PostHog's hosted MCP server helps agents inspect analytics, feature flags, errors, support signals, and HogQL queries across US or EU regions.",
    "category": "data_analytics",
    "creator_name": "PostHog",
    "icon_emoji": "🦔",
    "icon_color": "#f97316",
    "transport": "http",
    "default_url": "https://mcp.posthog.com/mcp",
    "default_command": null,
    "default_args": [],
    "auth_kind": "oauth_link",
    "credential_fields": [{ ...accessToken }],
    "prompts": [
      {
        "id": "posthog-prompt-1",
        "text": "Analyze activation funnel drop-off after the latest onboarding change."
      },
      {
        "id": "posthog-prompt-2",
        "text": "Inspect the feature flag rollout and list affected cohorts."
      },
      {
        "id": "posthog-prompt-3",
        "text": "Run a HogQL query for weekly retention by signup cohort."
      }
    ],
    "website_url": "https://posthog.com",
    "docs_url": "https://posthog.com/docs/model-context-protocol"
  },
  {
    "slug": "bigquery",
    "name": "BigQuery",
    "tagline": "Warehouse metadata and governed SQL analytics",
    "description": "Google Cloud's BigQuery MCP server exposes dataset and table metadata plus governed analytics tools through Google Cloud permissions.",
    "category": "data_analytics",
    "creator_name": "Google Cloud",
    "icon_emoji": "📊",
    "icon_color": "#4285f4",
    "transport": "http",
    "default_url": "https://bigquery.googleapis.com/mcp",
    "default_command": null,
    "default_args": [],
    "auth_kind": "oauth_link",
    "credential_fields": [{ ...accessToken }],
    "prompts": [
      {
        "id": "bigquery-prompt-1",
        "text": "List datasets relevant to product analytics and describe their tables."
      },
      {
        "id": "bigquery-prompt-2",
        "text": "Profile the events table before writing a retention query."
      },
      {
        "id": "bigquery-prompt-3",
        "text": "Explain how to optimize a costly scheduled BigQuery query."
      }
    ],
    "website_url": "https://cloud.google.com/bigquery",
    "docs_url": "https://docs.cloud.google.com/bigquery/docs/reference/mcp"
  },
  {
    "slug": "brave-search",
    "name": "Brave Search",
    "tagline": "Independent web, news, image, and local search",
    "description": "Brave's official search MCP server provides web search, news, images, videos, local results, and grounded answer capabilities through the Brave Search API.",
    "category": "research",
    "creator_name": "Brave Software",
    "icon_emoji": "🦁",
    "icon_color": "#fb542b",
    "transport": "stdio",
    "default_url": null,
    "default_command": "/usr/local/lib/opensui/mcp/brave-search/2.2.0/node_modules/@brave/brave-search-mcp-server/dist/index.js",
    "default_args": [
      "--transport",
      "stdio"
    ],
    "stdio_provisioning": stdioProvisioning('brave-search', '@brave/brave-search-mcp-server', '2.2.0', 'brave-search-mcp-server', 'dist/index.js'),
    "auth_kind": "api_key",
    "credential_fields": [
      {
        "key": "BRAVE_API_KEY",
        "label": "Brave Search API key",
        "target": "env",
        "header_prefix": null,
        "placeholder": "Paste your Brave Search API key",
        "required": true,
        "help": "Use a Search plan key unless grounded Answers access is explicitly required."
      }
    ],
    "prompts": [
      {
        "id": "brave-search-prompt-1",
        "text": "Research current best practices for MCP streamable HTTP authentication."
      },
      {
        "id": "brave-search-prompt-2",
        "text": "Find recent release notes for the upstream framework before upgrading."
      },
      {
        "id": "brave-search-prompt-3",
        "text": "Compare three credible sources about SQLite WAL busy-timeout behavior."
      }
    ],
    "website_url": "https://brave.com/search/api/",
    "docs_url": "https://github.com/brave/brave-search-mcp-server/"
  },
  {
    "slug": "firecrawl",
    "name": "Firecrawl",
    "tagline": "Web scraping, crawling, search, and extraction",
    "description": "Firecrawl's hosted MCP server scrapes pages, searches the web, crawls sites, maps URLs, and extracts structured data for research and automation.",
    "category": "research",
    "creator_name": "Firecrawl",
    "icon_emoji": "🔥",
    "icon_color": "#ea580c",
    "transport": "http",
    "default_url": "https://mcp.firecrawl.dev/v2/mcp",
    "default_command": null,
    "default_args": [],
    "auth_kind": "api_key",
    "credential_fields": [
      {
        "key": "Authorization",
        "label": "Firecrawl API key",
        "target": "header",
        "header_prefix": "Bearer ",
        "placeholder": "Paste your Firecrawl API key",
        "required": true,
        "help": "Use a key scoped to the workspace that should pay for crawl and extraction usage."
      }
    ],
    "prompts": [
      {
        "id": "firecrawl-prompt-1",
        "text": "Scrape the competitor changelog and summarize relevant MCP security updates."
      },
      {
        "id": "firecrawl-prompt-2",
        "text": "Map the documentation site before choosing pages for deep extraction."
      },
      {
        "id": "firecrawl-prompt-3",
        "text": "Extract structured pricing data from the approved public source."
      }
    ],
    "website_url": "https://firecrawl.dev",
    "docs_url": "https://github.com/firecrawl/firecrawl-mcp-server"
  },
  {
    "slug": "exa",
    "name": "Exa",
    "tagline": "Neural web search and research-grade fetching",
    "description": "Exa's hosted MCP server provides web search, code search, page fetching, research agents, and Exa Connect tools.",
    "category": "research",
    "creator_name": "Exa",
    "icon_emoji": "🔎",
    "icon_color": "#0f766e",
    "transport": "http",
    "default_url": "https://mcp.exa.ai/mcp",
    "default_command": null,
    "default_args": [],
    "auth_kind": "api_key",
    "credential_fields": [
      {
        "key": "x-api-key",
        "label": "Exa API key",
        "target": "header",
        "header_prefix": null,
        "placeholder": "Paste your Exa API key",
        "required": true,
        "help": "Create a key in the Exa dashboard; the key is sent as the x-api-key header."
      }
    ],
    "prompts": [
      {
        "id": "exa-prompt-1",
        "text": "Find high-quality recent sources about MCP authorization and summarize disagreements."
      },
      {
        "id": "exa-prompt-2",
        "text": "Search for examples of DNS pinning in hardened HTTP clients."
      },
      {
        "id": "exa-prompt-3",
        "text": "Research how competitor agent products expose per-application permissions."
      }
    ],
    "website_url": "https://exa.ai",
    "docs_url": "https://exa.ai/docs/get-started/exa-mcp"
  },
  {
    "slug": "apify",
    "name": "Apify",
    "tagline": "Thousands of scraping and automation actors",
    "description": "Apify's official MCP server discovers and runs Actors for web scraping, data extraction, browser automation, monitoring, and marketplace tools.",
    "category": "automation",
    "creator_name": "Apify",
    "icon_emoji": "🤖",
    "icon_color": "#22c55e",
    "transport": "http",
    "default_url": "https://mcp.apify.com",
    "default_command": null,
    "default_args": [],
    "auth_kind": "api_key",
    "credential_fields": [
      {
        "key": "Authorization",
        "label": "Apify API token",
        "target": "header",
        "header_prefix": "Bearer ",
        "placeholder": "Paste your Apify API token",
        "required": true,
        "help": "Create a token in Apify Console and use the least-capable workspace permissions available."
      }
    ],
    "prompts": [
      {
        "id": "apify-prompt-1",
        "text": "Find an Actor that extracts public product reviews and compare its input schema."
      },
      {
        "id": "apify-prompt-2",
        "text": "Run the approved sitemap extraction Actor and summarize the structured output."
      },
      {
        "id": "apify-prompt-3",
        "text": "Inspect the last Actor run failure before retrying with narrower input."
      }
    ],
    "website_url": "https://apify.com",
    "docs_url": "https://docs.apify.com/mcp"
  },
  {
    "slug": "obsidian",
    "name": "Obsidian",
    "tagline": "Local vault notes through the REST plugin",
    "description": "The Obsidian Local REST API plugin's built-in MCP server exposes live vault notes, search, metadata, and commands on loopback with bearer authentication.",
    "category": "documents",
    "creator_name": "Obsidian Local REST API",
    "icon_emoji": "🪶",
    "icon_color": "#7c3aed",
    "transport": "http",
    "default_url": "http://127.0.0.1:27123/mcp/",
    "default_command": null,
    "default_args": [],
    "auth_kind": "api_key",
    "credential_fields": [
      {
        "key": "Authorization",
        "label": "Obsidian Local REST API key",
        "target": "header",
        "header_prefix": "Bearer ",
        "placeholder": "Paste the plugin-generated API key",
        "required": true,
        "help": "Copy the key from Obsidian Settings → Community Plugins → Local REST API. Prefer the plain loopback endpoint only on a trusted machine."
      }
    ],
    "prompts": [
      {
        "id": "obsidian-prompt-1",
        "text": "Search my vault for notes about MCP gateway design and summarize open questions."
      },
      {
        "id": "obsidian-prompt-2",
        "text": "Append today’s architecture decision to the correct engineering note."
      },
      {
        "id": "obsidian-prompt-3",
        "text": "Find todos in project notes that are due this week."
      }
    ],
    "website_url": "https://obsidian.md",
    "docs_url": "https://github.com/coddingtonbear/obsidian-local-rest-api"
  }
] as ApplicationCatalogEntry[];
}

function demoTools(slug: string): ApplicationToolSummary[] {
  const prefix = slug.replaceAll('-', '_');
  return [
    { name: `${prefix}_search`, description: 'Search records, pages, or resources visible to the connected account.', input_schema: { type: 'object' } },
    { name: `${prefix}_get`, description: 'Read one record with the exact ids returned by search.', input_schema: { type: 'object' } },
    { name: `${prefix}_update`, description: 'Prepare a reviewable update through the brokered MCP gateway.', input_schema: { type: 'object' } },
  ];
}

function demoInstalledApplication(input: {
  id: string;
  slug: string;
  status: InstalledApplication['status'];
  enabled?: boolean;
  hasCredentials?: boolean;
  access?: InstalledApplication['agent_access_mode'];
  allowedAgentIds?: string[];
  tools?: ApplicationToolSummary[];
  lastError?: string | null;
  probedMinutesAgo?: number | null;
}): InstalledApplication {
  const catalog = createDemoApplicationCatalog().find((entry) => entry.slug === input.slug);
  if (!catalog) throw new Error(`unknown demo application ${input.slug}`);
  const enabled = input.enabled ?? true;
  const hasCredentials = input.hasCredentials ?? false;
  return {
    id: input.id,
    slug: catalog.slug,
    name: catalog.name,
    tagline: catalog.tagline,
    category: catalog.category,
    transport: catalog.transport,
    allow_stdio_network: false,
    url: catalog.default_url,
    command: catalog.default_command,
    args: catalog.default_args,
    auth_kind: catalog.auth_kind,
    credential_keys: catalog.credential_fields.map((field) => field.key),
    header_prefixes: demoApplicationHeaderPrefixes(catalog.credential_fields),
    has_credentials: hasCredentials,
    enabled,
    status: input.status,
    agent_access_mode: input.access ?? 'all_agents',
    allowed_agent_ids: input.allowedAgentIds ?? [],
    discovered_tools: input.tools ?? [],
    last_probed_at: input.probedMinutesAgo == null ? null : minutesAgo(input.probedMinutesAgo),
    last_error: input.lastError ?? null,
    created_at: minutesAgo(2_880),
    updated_at: minutesAgo(38),
  };
}

export function createDemoApplications(): InstalledApplication[] {
  return [
    demoInstalledApplication({
      id: 'app_github', slug: 'github', status: 'connected', hasCredentials: true, tools: demoTools('github'), probedMinutesAgo: 18,
    }),
    demoInstalledApplication({
      id: 'app_posthog', slug: 'posthog', status: 'needs_credentials', hasCredentials: false, access: 'selected_agents', allowedAgentIds: ['agent_kori', 'agent_mizu'],
    }),
    demoInstalledApplication({
      id: 'app_figma', slug: 'figma', status: 'error', lastError: 'The provider connection could not be reached during the last brokered probe.', probedMinutesAgo: 54,
    }),
    demoInstalledApplication({
      id: 'app_context7', slug: 'context7', status: 'not_tested', hasCredentials: true,
    }),
    demoInstalledApplication({
      id: 'app_obsidian', slug: 'obsidian', status: 'disabled', enabled: false, hasCredentials: true,
    }),
  ];
}

export function createDemoApplicationTools(application: Pick<InstalledApplication, 'slug' | 'name'>): ApplicationToolSummary[] {
  return demoTools(application.slug ?? application.name.toLowerCase().replace(/[^a-z0-9]+/g, '_'));
}

export function createOfflineMission(input: CreateMissionRequest): MissionSummaryDto {
  return {
    id: uid('mission'),
    title: input.title,
    mode: input.mode,
    status: 'ACTIVE',
    progress_pct: 0,
    active_items: 0,
    completed_items: 0,
    blocked_items: 0,
    updated_at: isoNow(),
  };
}

export function createDemoPlaybooks(): PlaybookSummaryDto[] {
  return [
    {
      id: 'playbook_parity_sync',
      slug: 'cross-platform-parity-sync',
      title: 'Cross-Platform Parity Sync',
      description: 'Bottom-up layer ordering, file-pair ledger, parallel worktree fan-out, verification evidence, and human approval gate.',
      node_count: 6,
      is_valid: true,
      updated_at: minutesAgo(18),
    },
    {
      id: 'playbook_ci_healer',
      slug: 'ci-auto-healer',
      title: 'CI Auto-Healer',
      description: 'Watch checks, reproduce failures in a sandbox, bound retries, and escalate with evidence instead of looping forever.',
      node_count: 5,
      is_valid: true,
      updated_at: minutesAgo(31),
    },
    {
      id: 'playbook_dreaming',
      slug: 'memory-dreaming',
      title: 'Memory Dreaming & Dedupe',
      description: 'Nightly cognition maintenance that consolidates lessons into reviewable Git-backed memory commits.',
      node_count: 4,
      is_valid: false,
      updated_at: minutesAgo(52),
    },
  ];
}

export function createOfflinePlaybook(input: CreatePlaybookRequest): PlaybookSummaryDto {
  return {
    id: uid('playbook'),
    slug: input.slug,
    title: input.title,
    description: input.markdown.split('\n').find((line) => line.trim().length > 0)?.replace(/^#+\s*/, '').slice(0, 140) ?? 'Custom OpenSUI playbook',
    node_count: Math.max(1, (input.markdown.match(/"kind"\s*:/g) ?? input.markdown.match(/^##?\s+/gm) ?? []).length),
    // The demo only checks that a PIR block exists; the daemon runs the real validator.
    is_valid: /```(json opensui-pir|opensui-pir|json)\s*\n/.test(input.markdown),
    updated_at: isoNow(),
  };
}

export function createDemoQuotaLimits(): QuotaLimitsResponse {
  return {
    global_human_reserve_pct: 20,
    providers: [
      {
        provider_id: 'claude-code',
        account_id: 'claude-code:demo',
        label: 'Claude',
        account_email: 'you@example.com',
        used_pct: 64,
        remaining_pct: 36,
        human_reserve_pct: 20,
        effective_human_reserve_pct: 20,
        burn_rate_pct_per_hour: 6.5,
        reset_at: minutesFromNow(118),
        status: 'on pace',
        active_model: 'Claude Sonnet 4.5',
      },
      {
        provider_id: 'codex',
        account_id: 'codex:demo',
        label: 'Codex',
        account_email: 'workspace-pool@example.com',
        used_pct: 48,
        remaining_pct: 52,
        human_reserve_pct: 20,
        effective_human_reserve_pct: 20,
        burn_rate_pct_per_hour: 3.2,
        reset_at: minutesFromNow(264),
        status: 'comfortable',
        active_model: 'GPT-5 Codex',
      },
      {
        provider_id: 'gemini',
        account_id: 'gemini:demo',
        label: 'Gemini',
        account_email: null,
        used_pct: 37,
        remaining_pct: 63,
        human_reserve_pct: 20,
        effective_human_reserve_pct: 20,
        burn_rate_pct_per_hour: 1.4,
        reset_at: minutesFromNow(421),
        status: 'comfortable',
        active_model: 'Gemini 2.5 Pro',
      },
      {
        provider_id: 'opencode',
        account_id: 'opencode:demo',
        label: 'OpenCode',
        account_email: 'byo-subscription@example.com',
        used_pct: 73,
        remaining_pct: 27,
        human_reserve_pct: 20,
        effective_human_reserve_pct: 20,
        burn_rate_pct_per_hour: 8.8,
        reset_at: minutesFromNow(88),
        status: 'near autonomous ceiling',
        active_model: 'OpenCode Sonnet',
      },
      {
        provider_id: 'local-gpu',
        account_id: 'local-gpu:demo',
        label: 'Local GPU',
        account_email: null,
        used_pct: 22,
        remaining_pct: 78,
        human_reserve_pct: 20,
        effective_human_reserve_pct: 20,
        burn_rate_pct_per_hour: 0.7,
        reset_at: null,
        status: 'always on',
        active_model: 'Qwen3 Coder 32B',
      },
    ],
  };
}

export function createDemoQuotaCosts(): QuotaCostsResponse {
  return {
    total_usd_today: 3.13,
    total_usd_month: 42.87,
    by_provider: [
      { provider_id: 'claude-code', input_tokens: 212_400, output_tokens: 41_800, cached_tokens: 96_200, cost_usd: 1.84 },
      { provider_id: 'codex', input_tokens: 98_500, output_tokens: 18_900, cached_tokens: 37_100, cost_usd: 0.37 },
      { provider_id: 'gemini', input_tokens: 142_000, output_tokens: 27_400, cached_tokens: 22_600, cost_usd: 0.92 },
      { provider_id: 'local-gpu', input_tokens: 88_000, output_tokens: 19_500, cached_tokens: 0, cost_usd: 0 },
    ],
  };
}

export function createDemoRouteDecision(input: RouterRouteRequest): RouterDecisionDto {
  const reasoning = Boolean(input.require_reasoning) || /review|architecture|reason/i.test(input.task_kind);
  const large = (input.prompt_tokens ?? 0) > 80_000;
  const provider = reasoning ? 'claude-code' : large ? 'gemini' : /verify|test|implement|code/i.test(input.task_kind) ? 'codex' : 'local-gpu';
  const model =
    provider === 'claude-code'
      ? 'Claude Sonnet 4.5'
      : provider === 'gemini'
        ? 'Gemini 2.5 Pro'
        : provider === 'codex'
          ? 'GPT-5 Codex'
          : 'Qwen3 Coder 32B';
  return {
    provider_id: provider,
    model_id: model,
    reason: reasoning
      ? 'Reasoning-sensitive work stays on the strongest interactive model while preserving the human reserve.'
      : large
        ? 'Large context fits Gemini best right now; cheaper local and Codex fallbacks remain available.'
        : 'Implementation and verification fit the current Codex quota window at the lowest expected cost.',
    fallback_chain: provider === 'codex' ? ['claude-code', 'gemini', 'local-gpu'] : ['codex', 'gemini', 'local-gpu'],
    reserved_human_headroom_pct: 20,
  };
}

export function createDemoKnowledgeDirectives(): KnowledgeDirectiveDto[] {
  return [
    { id: 'directive_agents', name: 'AGENTS.md Covenant', scope: 'repo', path: 'AGENTS.md', token_estimate: 2_800, status: 'active' },
    { id: 'directive_spec', name: 'Master Spec v3.0', scope: 'repo', path: 'docs/SPEC.md', token_estimate: 18_400, status: 'indexed' },
    { id: 'directive_ui', name: 'UI Addendum', scope: 'repo', path: 'docs/UI_ADDENDUM.md', token_estimate: 5_900, status: 'indexed' },
    { id: 'directive_memory', name: 'Personal Memory Drive', scope: 'user', path: '~/.opensui/cognition/MEMORY.md', token_estimate: 1_700, status: 'fresh' },
  ];
}

export function createDemoKnowledgeScanResult(repoPath: string): KnowledgeScanResultDto {
  return {
    scanned: repoPath.includes('opensui') ? 148 : 32,
    directives: 4,
    conflicts: repoPath.includes('conflict') ? 1 : 0,
  };
}

export function createDemoContextPack(input: ContextPackRequest): ContextPackResultDto {
  const budget = input.token_budget ?? 8_000;
  return {
    total_tokens: Math.min(budget, 4_860),
    citations: [
      { path: 'docs/SPEC.md', symbol: 'Mission State Machine', score: 0.94 },
      { path: 'apps/web-ui/src/state/workspace.tsx', symbol: 'WorkspaceProvider', score: 0.91 },
      { path: 'apps/web-ui/src/lib/api.ts', symbol: 'api', score: 0.89 },
    ],
    summary_markdown: [
      '## Demo context pack',
      '',
      `Query: **${input.query}** in \`${input.repo_path}\`.`,
      '',
      '### Read these first',
      '- `docs/SPEC.md` — mission state machine',
      '- `apps/web-ui/src/state/workspace.tsx` — live and demo wiring',
      '',
      '### Verify with',
      '```bash',
      'pnpm exec tsc --noEmit && pnpm test',
      '```',
    ].join('\n'),
  };
}

export function createDemoForgePrs(): ForgePrSummaryDto[] {
  return [
    {
      id: 'pr_login_parity',
      number: 42,
      repo: 'opensui/mobile-parity',
      provider: 'github',
      host: 'github.com',
      title: 'Port LoginScreen.kt parity slice',
      branch: 'parity/auth-login',
      status: 'open',
      head_sha: 'demo-head-login-42',
      latest_guide_seq: 1,
      review_decision: null,
      owner_review_decision: null,
      owner_reviewed_head_sha: null,
      owner_reviewed_at: null,
      checks_state: 'passing',
      risk_level: 'low',
      estimated_review_seconds: 45,
      url: 'https://github.com/opensui/mobile-parity/pull/42',
      owner_review_posting: null,
    },
    {
      id: 'pr_ci_healer',
      number: 43,
      repo: 'opensui/mobile-parity',
      provider: 'github',
      host: 'github.com',
      title: 'Stabilize Android CI Gradle wrapper',
      branch: 'fix/android-ci',
      status: 'open',
      head_sha: 'demo-head-ci-43',
      latest_guide_seq: 1,
      review_decision: null,
      owner_review_decision: null,
      owner_reviewed_head_sha: null,
      owner_reviewed_at: null,
      checks_state: 'failing',
      risk_level: 'medium',
      estimated_review_seconds: 60,
      url: 'https://github.com/opensui/mobile-parity/pull/43',
      owner_review_posting: null,
    },
  ];
}

export function createDemoForgePrGuide(prId: string): ForgePrGuideDto {
  const risky = prId.includes('ci');
  return {
    pr_id: prId,
    generated_at: '2026-11-28T09:00:00.000Z',
    guide_version: 1,
    generation_seq: 1,
    summary: risky
      ? 'CI wrapper stabilization with one meaningful supply-chain checkpoint to verify before approval.'
      : 'Login parity slice is small, evidence-backed, and shaped for a fast mobile review.',
    risk_level: risky ? 'medium' : 'low',
    estimated_review_seconds: risky ? 60 : 45,
    walkthrough_steps: [
      {
        order: 1,
        title: risky ? 'Confirm wrapper provenance' : 'Scan the auth state reducer',
        file_path: risky ? 'gradle/wrapper/gradle-wrapper.properties' : 'feature/auth/LoginViewModel.kt',
        explanation: risky
          ? 'Check the distribution URL and checksum first; this is the only supply-chain-sensitive line in the diff.'
          : 'Verify loading, error, biometric-success, and fallback states mirror the iOS source instead of dropping edge cases.',
        risk_note: risky ? 'Never approve a wrapper checksum change without provenance evidence.' : null,
      },
      {
        order: 2,
        title: 'Read the behavioral diff hotspot',
        file_path: risky ? '.github/workflows/android-ci.yml' : 'feature/auth/LoginScreen.kt',
        explanation: risky
          ? 'Confirm the CI change only pins the toolchain and does not widen secret or write permissions.'
          : 'The UI wiring should preserve error recovery and accessibility labels; most visual lines are mechanical parity mapping.',
      },
      {
        order: 3,
        title: 'Check evidence, then decide',
        file_path: risky ? '.github/workflows/android-ci.yml' : 'feature/auth/src/test/java/LoginViewModelTest.kt',
        explanation: risky
          ? 'A clean-sandbox reproduction and bounded retry receipt are attached; no infinite self-healing loop ran.'
          : '42/42 unit tests, lint, screen recording, and hidden rollback checkpoint are attached. Approve if the hotspot looks right.',
      },
    ],
    // The rich, diff-grounded projection a live daemon returns, so the demo guide shows the same
    // evidence the daemon would: real hunks, full coverage, and the verification receipt.
    ...(risky ? demoCiGuideEvidence : demoLoginGuideEvidence),
  } as ForgePrGuideDto;
}

const demoLoginGuideEvidence = {
  status: 'ready',
  evidence_state: 'diff_grounded',
  coverage_complete: true,
  coverage: { changed_files: 4, covered_files: 4, generated_excluded: 0 },
  head_sha: 'demo-head-login-42',
  diff_hunks: [
    {
      path: 'feature/auth/LoginViewModel.kt',
      header: '@@ -18,6 +18,12 @@ class LoginViewModel',
      lines: [
        '     fun onSubmit(email: String, password: String) {',
        '-        state = LoginState.Loading',
        '+        if (state is LoginState.Loading) return',
        '+        state = LoginState.Loading',
        '         viewModelScope.launch {',
        '-            state = repository.login(email, password).toState()',
        '+            state = repository.login(email, password)',
        '+                .fold(onSuccess = { LoginState.SignedIn(it) }, onFailure = { LoginState.Error(it.toMessage()) })',
        '         }',
        '     }',
      ],
    },
    {
      path: 'feature/auth/LoginScreen.kt',
      header: '@@ -40,4 +40,9 @@ fun LoginScreen',
      lines: [
        '     PasswordField(value = password, onValueChange = onPassword)',
        '+    if (state is LoginState.Error) {',
        '+        ErrorBanner(message = state.message, modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })',
        '+    }',
        '+    BiometricButton(enabled = canUseBiometrics, onClick = onBiometric)',
        '     PrimaryButton(text = stringResource(R.string.sign_in), onClick = onSubmit)',
      ],
    },
    {
      path: 'feature/auth/src/main/res/values/strings.xml',
      header: '@@ -4,3 +4,4 @@',
      lines: [
        '     <string name="sign_in">Sign in</string>',
        '+    <string name="login_error_generic">We could not sign you in. Check your details and try again.</string>',
        ' </resources>',
      ],
    },
    {
      path: 'feature/auth/src/test/java/LoginViewModelTest.kt',
      header: '@@ -31,3 +31,12 @@ class LoginViewModelTest',
      lines: [
        '     @Test fun emitsLoadingThenSignedIn() = runTest { /* … */ }',
        '+',
        '+    @Test fun ignoresDoubleSubmitWhileLoading() = runTest {',
        '+        viewModel.onSubmit("a@b.co", "pw")',
        '+        viewModel.onSubmit("a@b.co", "pw")',
        '+        assertEquals(1, repository.loginCalls)',
        '+    }',
        '+',
        '+    @Test fun mapsFailureToErrorState() = runTest { /* … */ }',
        ' }',
      ],
    },
  ],
  verification_proof: {
    commands: [
      { cmd: './gradlew testDebugUnitTest', status: 'passed', evidence: '42/42 tests passed in a clean worktree' },
      { cmd: './gradlew lintDebug', status: 'passed', evidence: 'No new warnings' },
    ],
    ci_summary: { required_passing: 6, required_pending: 0, required_failed: 0 },
    coverage_notes: 'Loading, error, biometric success and password fallback branches all have unit coverage.',
    visual_evidence: [{ kind: 'screen recording', path: 'artifacts/auth/login-parity.mp4', caption: 'Login flow on a Pixel 8 emulator' }],
  },
};

const demoCiGuideEvidence = {
  status: 'ready',
  evidence_state: 'diff_grounded',
  coverage_complete: true,
  coverage: { changed_files: 2, covered_files: 2, generated_excluded: 0 },
  head_sha: 'demo-head-ci-43',
  diff_hunks: [
    {
      path: 'gradle/wrapper/gradle-wrapper.properties',
      header: '@@ -1,5 +1,6 @@',
      lines: [
        ' distributionBase=GRADLE_USER_HOME',
        '-distributionUrl=https\\://services.gradle.org/distributions/gradle-8.7-bin.zip',
        '+distributionUrl=https\\://services.gradle.org/distributions/gradle-8.10.2-bin.zip',
        '+distributionSha256Sum=31c55713e40233a8303827ceb42ca48a47267a0ad4bab9177123121e71524c26',
        ' zipStoreBase=GRADLE_USER_HOME',
      ],
    },
    {
      path: '.github/workflows/android-ci.yml',
      header: '@@ -21,3 +21,4 @@ jobs:',
      lines: [
        '       - uses: gradle/actions/setup-gradle@v4',
        '+        with: { validate-wrappers: true }',
        '       - run: ./gradlew testDebugUnitTest --no-daemon',
      ],
    },
  ],
  verification_proof: {
    commands: [
      { cmd: './gradlew --version', status: 'passed', evidence: 'Gradle 8.10.2 from the pinned wrapper' },
      { cmd: 'sha256sum gradle-8.10.2-bin.zip', status: 'passed', evidence: 'Matches distributionSha256Sum' },
    ],
    ci_summary: { required_passing: 4, required_pending: 0, required_failed: 1 },
    coverage_notes: 'The instrumented emulator job still fails on the API 35 image; it looks unrelated to the wrapper pin but is not proven yet.',
  },
};

export function createDemoSandboxCapabilities(): SandboxCapabilitiesDto {
  return {
    active_tier: 'tier1',
    bwrap_available: true,
    container_runtime: null,
    tiers: [
      { tier: 'tier0', available: true, label: 'Tier 0 · trusted local process' },
      { tier: 'tier1', available: true, label: 'Tier 1 · Linux bubblewrap OS sandbox' },
      { tier: 'tier2', available: false, label: 'Tier 2 · rootless container' },
    ],
  };
}

export function createDemoConnectDevices(): ConnectDeviceDto[] {
  return [
    {
      device_id: 'device_iphone_sui',
      name: 'My Companion Phone',
      platform: 'ios',
      access_level: 'approve-and-review',
      fingerprint: 'demo-device-fingerprint-7F4A-9C2E-31D8',
      last_seen_at: minutesAgo(1),
      revoked: false,
    },
    {
      device_id: 'device_macbook_air',
      name: 'MacBook Air',
      platform: 'macos',
      access_level: 'full-control-plane',
      fingerprint: 'demo-device-fingerprint-B91E-04AF-D776',
      last_seen_at: minutesAgo(18),
      revoked: false,
    },
    {
      device_id: 'device_old_ipad',
      name: 'Old iPad',
      platform: 'ipados',
      access_level: 'read-only',
      fingerprint: 'demo-device-fingerprint-44C0-AA19-0E62',
      last_seen_at: minutesAgo(4320),
      revoked: true,
    },
  ];
}

export function createDemoPairingSession(deviceName = 'Companion device'): ConnectPairingSessionDto {
  const sessionId = uid('pair');
  const raw = crockfordBase32Code(PAIRING_CODE_LENGTH);
  return {
    session_id: sessionId,
    // A demo offer carries no key material; real offers do, which is why this is never shown as text.
    qr_uri: `opensui://pair?demo=1&session=${encodeURIComponent(sessionId)}&name=${encodeURIComponent(deviceName)}`,
    short_code: groupPairingCode(raw),
    sas_fingerprint: '',
    sas_verified: false,
    expires_at: minutesFromNow(5),
  };
}

export function demoDeviceIdForPairingSession(sessionId: string): string {
  return `device_${sessionId.replace(/[^a-zA-Z0-9]+/g, '_')}`;
}

/** Offline demo copy of the daemon's pairing attention shape, clearly surfaced as a demo in the UI. */
export function createDemoPairingAttention(sessionId: string, deviceName = 'My Companion Phone'): AttentionItem {
  const label = deviceName.trim() || 'My Companion Phone';
  const deviceId = demoDeviceIdForPairingSession(sessionId);
  const sas = groupPairingCode(crockfordBase32Code(PAIRING_CODE_LENGTH));
  const createdAt = isoNow();
  const expiresAt = new Date(Date.parse(createdAt) + 90_000).toISOString();
  return {
    id: `att_pair_${sessionId}`,
    agent_id: 'agent_kori',
    thread_id: null,
    delegated_task_id: null,
    kind: 'DEVICE_PAIRING',
    title: 'Approve remote device pairing',
    summary: `Remote device \`${label}\` (${deviceId}) requests scopes task-delegate, read-only. Compare SAS \`${sas}\` on both devices before approving.`,
    options: ['Approve pairing', 'Reject pairing'],
    context: {
      type: 'device_pairing',
      pairing_session_id: sessionId,
      device_id: deviceId,
      device_label: label,
      platform: 'ios',
      requested_scopes: ['read-only', 'task-delegate'],
      sas,
      expires_at: expiresAt,
    },
    resolved_at: null,
    resolution_payload: null,
    created_at: createdAt,
  };
}

/**
 * Simulates the companion appearing only after the viewer approves the demo pairing request.
 * It deliberately carries only the fields the real devices contract exposes.
 */
export function createDemoEnrolledConnectDevice(deviceId: string, deviceName = 'My Companion Phone'): ConnectDeviceDto {
  return {
    device_id: deviceId,
    name: deviceName.trim() || 'My Companion Phone',
    platform: 'ios',
    access_level: 'task-delegate',
    fingerprint: `demo-device-fingerprint-${crockfordBase32Code(12)}`,
    paired_via: 'local-tofu',
    enrolled_at: isoNow(),
    pairing_session_id: 'demo-pairing-session',
    last_seen_at: isoNow(),
    trust_state: 'trusted',
    revoked: false,
  };
}

export function createDemoProviderCapabilities(): ProviderCapability[] {
  const provider = (provider_id: string, display_name: string, models: string[], binary_available = true): ProviderCapability => ({
    provider_id,
    display_name,
    binary_available,
    models,
    supports_mcp: provider_id !== 'local',
    supports_resume: provider_id === 'claude-code',
  });
  return [
    provider('claude-code', 'Claude Code', ['claude-sonnet-5-5', 'claude-opus-5-5']),
    provider('codex', 'Codex', ['gpt-5-codex']),
    provider('gemini', 'Gemini CLI', ['gemini-2.5-pro']),
    provider('opencode', 'OpenCode', ['opencode-default']),
    provider('local', 'Local (OpenAI-compatible)', ['qwen3-coder-32b'], false),
  ];
}

export interface DemoFolder {
  id: string;
  name: string;
  agentIds: string[];
  children: DemoFolder[];
}

/** Sample folder layout for the demo workspace only. Live mode derives folders from real paths. */
export const demoFolderTree: DemoFolder[] = [
  {
    id: 'mobile-team',
    name: 'Mobile Parity Team',
    agentIds: [],
    children: [
      {
        id: 'ios-android-sync',
        name: '# ios-android-sync',
        agentIds: ['agent_kori'],
        children: [
          { id: 'device-evidence', name: '# device-evidence', agentIds: ['agent_mizu'], children: [] },
          { id: 'ios-watchtower', name: '# ios-watchtower', agentIds: ['agent_aqua'], children: [] },
        ],
      },
    ],
  },
  {
    id: 'backend-team',
    name: 'Backend Team',
    agentIds: [],
    children: [
      { id: 'control-plane', name: '# control-plane', agentIds: ['agent_sora'], children: [] },
    ],
  },
];

export const demoPinnedAgentIds = ['agent_kori', 'agent_sora'];

export interface DemoWorkspace {
  providers: ProviderCapability[];
  agents: Agent[];
  threads: Thread[];
  messagesByThread: Record<string, ThreadMessage[]>;
  delegationsByThread: Record<string, DelegatedTask[]>;
  attention: AttentionItem[];
  missions: MissionSummaryDto[];
  playbooks: PlaybookSummaryDto[];
  quotaLimits: QuotaLimitsResponse;
  quotaCosts: QuotaCostsResponse;
  knowledgeDirectives: KnowledgeDirectiveDto[];
  forgePrs: ForgePrSummaryDto[];
  sandboxCapabilities: SandboxCapabilitiesDto;
  connectDevices: ConnectDeviceDto[];
}

export function createDemoWorkspace(): DemoWorkspace {
  const agents: Agent[] = [
    makeAgent({
      id: 'agent_kori',
      name: 'Kori',
      role: 'Android Parity Lead',
      executionRole: 'ORCHESTRATOR',
      status: 'WAITING_FOR_CHILDREN',
      provider: 'claude-code',
      model: 'Claude Sonnet 4.5',
      access: 'AUTONOMOUS_PR',
      instructions: 'Own the iOS → Android parity mission. Verify before asking the human.',
      config: {
        shape: 'classic_tear',
        material: 'aqua_glass',
        primary_color: '#3fb2f9',
        core_glow_color: '#c4f4ff',
        accent_color: '#1785e6',
        resting_expression: 'cheerful',
      },
    }),
    makeAgent({
      id: 'agent_mizu',
      name: 'Mizu',
      role: 'Verification Rainkeeper',
      status: 'VERIFYING',
      provider: 'codex',
      model: 'GPT-5 Codex',
      instructions: 'Run builds, tests, browser and device evidence. Never trust claims without artifacts.',
      config: {
        shape: 'chubby_mochi',
        material: 'jelly_slime',
        primary_color: '#34d3a6',
        core_glow_color: '#ccfbea',
        accent_color: '#0f9f77',
        resting_expression: 'attentive',
      },
    }),
    makeAgent({
      id: 'agent_aqua',
      name: 'Aqua',
      role: 'iOS Source Watcher',
      status: 'ROUTINE_CHECKING',
      provider: 'gemini',
      model: 'Gemini 2.5 Pro',
      instructions: 'Watch iOS source diffs quietly and produce tiny delta sync tickets only when SHA changes.',
      config: {
        shape: 'rain_spirit',
        material: 'plush_felt',
        primary_color: '#a996fb',
        core_glow_color: '#ede9fe',
        accent_color: '#7c66ea',
        resting_expression: 'calm_zen',
      },
    }),
    makeAgent({
      id: 'agent_sora',
      name: 'Sora',
      role: 'Cross-Model PR Reviewer',
      status: 'NEEDS_REVIEW',
      provider: 'opencode',
      model: 'OpenCode Sonnet',
      instructions: 'Perform fresh adversarial review, summarize risks honestly, and prepare mobile review guides.',
      config: {
        shape: 'chubby_mochi',
        material: 'cyber_mercury',
        primary_color: '#f58cc0',
        core_glow_color: '#ffe3f0',
        accent_color: '#9b7bff',
        resting_expression: 'cool',
      },
    }),
  ];

  const threads: Thread[] = [
    makeThread({
      id: 'thr_kori_main',
      agentId: 'agent_kori',
      title: 'Main Chat',
      workState: 'waiting_for_children',
      provider: 'claude-code',
      model: 'Claude Sonnet 4.5',
      used: 68_420,
    }),
    makeThread({
      id: 'thr_kori_auth',
      agentId: 'agent_kori',
      title: 'Port Auth #1',
      parent: 'thr_kori_main',
      relationship: 'fork',
      workState: 'working',
      provider: 'claude-code',
      model: 'Claude Sonnet 4.5',
      used: 22_810,
      branch: 'parity/auth-login',
    }),
    makeThread({
      id: 'thr_kori_ci',
      agentId: 'agent_kori',
      title: 'Fix CI',
      parent: 'thr_kori_main',
      relationship: 'fork',
      workState: 'rate_limit_waiting',
      provider: 'claude-code',
      model: 'Claude Sonnet 4.5',
      used: 15_320,
      branch: 'fix/android-ci',
    }),
    makeThread({
      id: 'thr_mizu_main',
      agentId: 'agent_mizu',
      title: 'Main Chat',
      workState: 'working',
      provider: 'codex',
      model: 'GPT-5 Codex',
      used: 41_222,
    }),
    makeThread({
      id: 'thr_aqua_main',
      agentId: 'agent_aqua',
      title: 'Main Chat',
      workState: 'idle',
      provider: 'gemini',
      model: 'Gemini 2.5 Pro',
      used: 11_840,
    }),
    makeThread({
      id: 'thr_sora_main',
      agentId: 'agent_sora',
      title: 'Main Chat',
      workState: 'result_available',
      provider: 'opencode',
      model: 'OpenCode Sonnet',
      used: 56_702,
    }),
  ];

  const messagesByThread: Record<string, ThreadMessage[]> = {
    thr_kori_main: [
      msg({
        id: 'msg_kori_1',
        threadId: 'thr_kori_main',
        seq: 1,
        role: 'user',
        content: 'Kori, please keep the iOS ➔ Android parity mission moving and only tap me when evidence is ready.',
      }),
      msg({
        id: 'msg_kori_2',
        threadId: 'thr_kori_main',
        seq: 2,
        role: 'assistant',
        content:
          'Absolutely — I split the remaining parity work into safe parallel worktrees. @Mizu is validating Gradle evidence while two child droplets review the auth port.',
        metadata: { mentions: ['agent_mizu'] },
      }),
      msg({
        id: 'msg_kori_3',
        threadId: 'thr_kori_main',
        seq: 3,
        role: 'tool_summary',
        createdBy: 'system',
        content: 'Gradle testDebugUnitTest passed 42/42. Browser smoke evidence attached. No raw secrets entered the transcript.',
      }),
      msg({
        id: 'msg_kori_4',
        threadId: 'thr_kori_main',
        seq: 4,
        role: 'assistant',
        content: '`LoginScreen.kt` port is ready for a **60-second human review**. Diff: +210/-12 across 4 files, with hidden checkpoint `refs/opensui/checkpoints/thr_kori_main/18`.',
        metadata: {
          ui_card: 'review_guide',
          pr_id: 'pr_login_parity',
          title: 'พอร์ตหน้า LoginScreen.kt เสร็จแล้ว',
          additions: 210,
          deletions: 12,
          files: 4,
          verdict: 'Verified by Mizu + fresh Sora review',
          evidence: ['Demo fixture: Gradle testDebugUnitTest 42/42', 'Demo fixture: hidden checkpoint recorded'],
        },
        createdAt: minutesAgo(2),
      }),
    ],
    thr_kori_auth: [
      msg({
        id: 'msg_auth_1',
        threadId: 'thr_kori_auth',
        seq: 1,
        role: 'system',
        createdBy: 'system',
        content: 'Side thread branched from Main Chat at message 2. Target lock: feature/auth/**.',
      }),
      msg({
        id: 'msg_auth_2',
        threadId: 'thr_kori_auth',
        seq: 2,
        role: 'assistant',
        content: 'Porting `Features/Auth/LoginView.swift` into idiomatic Kotlin while preserving loading, error, and biometric states.',
      }),
    ],
    thr_kori_ci: [
      msg({
        id: 'msg_ci_1',
        threadId: 'thr_kori_ci',
        seq: 1,
        role: 'system',
        createdBy: 'system',
        content: 'RATE_LIMIT_WAITING: recovery armed for the next provider window. Background wakeups do not count as user activity.',
      }),
    ],
    thr_mizu_main: [
      msg({
        id: 'msg_mizu_1',
        threadId: 'thr_mizu_main',
        seq: 1,
        role: 'assistant',
        content: 'I am reproducing the Android test matrix in a clean worktree before signing the verification receipt.',
      }),
    ],
    thr_aqua_main: [
      msg({
        id: 'msg_aqua_1',
        threadId: 'thr_aqua_main',
        seq: 1,
        role: 'assistant',
        content: 'iOS source SHA is unchanged since the last sync — zero token burn, quiet routine complete.',
      }),
    ],
    thr_sora_main: [
      msg({
        id: 'msg_sora_1',
        threadId: 'thr_sora_main',
        seq: 1,
        role: 'assistant',
        content: 'Fresh adversarial review complete: one low-risk copy nit, no architectural blockers, evidence bundle is ready.',
      }),
    ],
  };

  const delegationsByThread: Record<string, DelegatedTask[]> = {
    thr_kori_main: [
      {
        id: 'task_codex_review',
        provider: 'codex',
        model: 'gpt-5-codex',
        client_request_id: 'req_auth_review',
        parent_thread_id: 'thr_kori_main',
        child_thread_id: 'thr_child_codex_review',
        role: 'review',
        title: 'Codex fresh adversarial review',
        task_prompt: 'Review the Kotlin auth port for correctness, security, and hidden regressions.',
        isolation: 'worktree',
        target_paths: ['feature/auth/**'],
        verify_command: './gradlew testDebugUnitTest',
        max_retries: 3,
        retry_count: 0,
        output_schema: { type: 'object', required: ['verdict', 'findings'] },
        work_state: 'working',
        summary: null,
        output_json: null,
        delivered_at: null,
        created_at: secondsAgo(18),
        updated_at: isoNow(),
      },
      {
        id: 'task_gemini_research',
        provider: 'gemini',
        model: 'gemini-2.5-pro',
        client_request_id: 'req_biometric_research',
        parent_thread_id: 'thr_kori_main',
        child_thread_id: 'thr_child_gemini_research',
        role: 'research',
        title: 'Gemini biometric parity research',
        task_prompt: 'Compare iOS LocalAuthentication behavior with Android BiometricPrompt edge cases.',
        isolation: 'shared',
        target_paths: [],
        verify_command: null,
        max_retries: 2,
        retry_count: 0,
        output_schema: null,
        work_state: 'waiting_for_children',
        summary: null,
        output_json: null,
        delivered_at: null,
        created_at: minutesAgo(4),
        updated_at: isoNow(),
      },
      {
        id: 'task_claude_impl',
        provider: 'claude-code',
        model: 'claude-sonnet-5-5',
        client_request_id: 'req_login_impl',
        parent_thread_id: 'thr_kori_main',
        child_thread_id: 'thr_child_claude_impl',
        role: 'implementation',
        title: 'Claude LoginScreen implementation',
        task_prompt: 'Implement LoginScreen.kt and ViewModel parity slice in an isolated worktree.',
        isolation: 'worktree',
        target_paths: ['feature/auth/LoginScreen.kt', 'feature/auth/LoginViewModel.kt'],
        verify_command: './gradlew :feature:auth:testDebugUnitTest',
        max_retries: 3,
        retry_count: 1,
        output_schema: null,
        work_state: 'result_available',
        summary: 'Implemented screen, reducer, biometric fallback, and 42 focused tests.',
        output_json: { files_changed: 4, tests_passed: 42 },
        delivered_at: minutesAgo(3),
        created_at: minutesAgo(16),
        updated_at: minutesAgo(3),
      },
    ],
  };

  const attention: AttentionItem[] = [
    {
      id: 'att_pr_review',
      agent_id: 'agent_sora',
      thread_id: 'thr_sora_main',
      delegated_task_id: null,
      kind: 'DIFF_APPROVAL',
      title: 'Approve LoginScreen.kt parity PR?',
      summary: '+210/-12 · 42/42 tests passed · screen recording and hidden checkpoint attached.',
      options: ['Approve & Open PR', 'ดู 60s Review Guide', 'Request Changes'],
      resolved_at: null,
      resolution_payload: null,
      created_at: minutesAgo(2),
    },
    {
      id: 'att_arch_question',
      agent_id: 'agent_kori',
      thread_id: 'thr_kori_main',
      delegated_task_id: null,
      kind: 'ARCHITECTURE_QUESTION',
      title: 'Where should biometric fallback live?',
      summary: 'Kori found two valid placements and needs one product decision before continuing.',
      options: ['Repository layer', 'Feature ViewModel', 'Keep iOS structure'],
      resolved_at: null,
      resolution_payload: null,
      created_at: minutesAgo(7),
    },
    {
      id: 'att_secret',
      agent_id: 'agent_mizu',
      thread_id: 'thr_mizu_main',
      delegated_task_id: null,
      kind: 'SECRET_REQUEST',
      title: 'Browserstack device credential needed',
      summary: 'Mizu needs a brokered secret for one cloud-device verification run. It will never enter chat or SQLite.',
      options: ['Provide once', 'Use existing vault item', 'Skip cloud devices'],
      resolved_at: null,
      resolution_payload: null,
      created_at: minutesAgo(13),
    },
    {
      id: 'att_build_blocker',
      agent_id: 'agent_kori',
      thread_id: 'thr_kori_ci',
      delegated_task_id: null,
      kind: 'BUILD_BLOCKER',
      title: 'Gradle wrapper checksum mismatch',
      summary: 'Self-healing hit max retries. Choose a safe recovery action; dirty worktree has a hidden checkpoint.',
      options: ['Restore checkpoint', 'Retry in Tier 2 sandbox', 'Pause mission'],
      resolved_at: null,
      resolution_payload: null,
      created_at: minutesAgo(22),
    },
    {
      id: 'att_command',
      agent_id: 'agent_mizu',
      thread_id: 'thr_mizu_main',
      delegated_task_id: null,
      kind: 'COMMAND_APPROVAL',
      title: 'Allow the device smoke matrix to run with sudo?',
      summary: [
        'Verification command held pending human approval:',
        '$ sudo udevadm control --reload-rules && ./gradlew :app:connectedDebugAndroidTest',
        'Reasons: privilege escalation',
      ].join('\n'),
      options: ['Approve and run', 'Deny'],
      resolved_at: null,
      resolution_payload: null,
      created_at: minutesAgo(4),
    },
  ];

  return {
    providers: createDemoProviderCapabilities(),
    agents,
    threads,
    messagesByThread,
    delegationsByThread,
    attention,
    missions: createDemoMissions(),
    playbooks: createDemoPlaybooks(),
    quotaLimits: createDemoQuotaLimits(),
    quotaCosts: createDemoQuotaCosts(),
    knowledgeDirectives: createDemoKnowledgeDirectives(),
    forgePrs: createDemoForgePrs(),
    sandboxCapabilities: createDemoSandboxCapabilities(),
    connectDevices: createDemoConnectDevices(),
  };
}

export function createOfflineAgent(request: CreateAgentRequest): Agent {
  const now = isoNow();
  return {
    ...request,
    id: uid('agent'),
    status: 'IDLE',
    hidden_at: null,
    created_at: now,
    updated_at: now,
  };
}

export function createDemoProjects(): ProjectSummary[] {
  return [
    {
      id: 'proj_parity',
      name: 'Mobile Parity',
      slug: 'mobile-parity',
      description: 'Port the iOS app to Android with evidence-backed review loops.',
      repo_path: '/workspace/opensui-mobile',
      default_branch: 'main',
      aliases: ['@parity', 'checkout'],
      tags: ['mobile', 'android'],
      start_confirmation_mode: 'confirm_when_unsure',
      agent_count: 3,
      bound_group_count: 1,
      active_thread_count: 3,
      created_at: minutesAgo(10_080),
      updated_at: minutesAgo(12),
      archived_at: null,
    },
    {
      id: 'proj_ops',
      name: 'LINE Ops Hub',
      slug: 'line-ops-hub',
      description: 'Coordinate owner requests arriving through the shared LINE OA group.',
      repo_path: '/workspace/opensui-ops',
      default_branch: 'main',
      aliases: ['@erp', '@ops'],
      tags: ['line', 'operations'],
      start_confirmation_mode: 'always_confirm',
      agent_count: 2,
      bound_group_count: 1,
      active_thread_count: 1,
      created_at: minutesAgo(8_640),
      updated_at: minutesAgo(24),
      archived_at: null,
    },
  ];
}

export function createDemoProjectAssignments(): Record<string, ProjectAgentAssignment[]> {
  return {
    proj_parity: [
      { project_id: 'proj_parity', agent_id: 'agent_kori', role_in_project: 'Lead', is_primary: true, created_at: minutesAgo(9_000), updated_at: minutesAgo(20) },
      { project_id: 'proj_parity', agent_id: 'agent_mizu', role_in_project: 'QA', is_primary: false, created_at: minutesAgo(9_000), updated_at: minutesAgo(20) },
      { project_id: 'proj_parity', agent_id: 'agent_sora', role_in_project: 'Review', is_primary: false, created_at: minutesAgo(9_000), updated_at: minutesAgo(20) },
    ],
    proj_ops: [
      { project_id: 'proj_ops', agent_id: 'agent_sora', role_in_project: 'Lead', is_primary: true, created_at: minutesAgo(8_000), updated_at: minutesAgo(30) },
      { project_id: 'proj_ops', agent_id: 'agent_aqua', role_in_project: 'Research', is_primary: false, created_at: minutesAgo(8_000), updated_at: minutesAgo(30) },
    ],
  };
}

export function createOfflineProject(input: CreateProjectRequest): ProjectSummary {
  const now = isoNow();
  return {
    id: uid('proj'),
    name: input.name.trim(),
    slug: input.slug?.trim() || input.name.trim().toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'project',
    description: input.description?.trim() || null,
    repo_path: input.repo_path.trim(),
    default_branch: input.default_branch?.trim() || 'main',
    aliases: input.aliases ?? [],
    tags: input.tags ?? [],
    start_confirmation_mode: input.start_confirmation_mode ?? 'always_confirm',
    agent_count: 0,
    bound_group_count: 0,
    active_thread_count: 0,
    created_at: now,
    updated_at: now,
    archived_at: null,
  };
}

export function createDemoLineChannels(): LineChannelRecord[] {
  return [
    {
      id: 'line_chan_dedicated',
      name: 'Kori Direct OA',
      routing_mode: 'dedicated',
      agent_id: 'agent_kori',
      bot_user_id: 'Udemo_kori_bot',
      bot_display_name: 'Kori OA',
      mention_aliases: ['@kori', '@parity'],
      owner_user_ids: ['Uowner_demo'],
      allowed_approver_user_ids: ['Ulead_demo'],
      allowed_group_ids: [],
      approval_actor_policy: 'owner_and_allowed_only',
      default_confirmation_mode: 'confirm_when_unsure',
      has_channel_secret: true,
      has_access_token: true,
      enabled: true,
      webhook_path: '/webhooks/line/line_chan_dedicated',
      created_at: minutesAgo(4_320),
      updated_at: minutesAgo(45),
    },
    {
      id: 'line_chan_hub',
      name: 'Team Group Hub OA',
      routing_mode: 'group_hub',
      agent_id: null,
      bot_user_id: 'Udemo_hub_bot',
      bot_display_name: 'OpenSUI Hub',
      mention_aliases: ['@mizu', '@agent1', '@sui'],
      owner_user_ids: ['Uowner_demo'],
      allowed_approver_user_ids: ['Ulead_demo', 'Uops_demo'],
      allowed_group_ids: ['Cdemo_team_group'],
      approval_actor_policy: 'owner_and_allowed_only',
      default_confirmation_mode: 'always_confirm',
      has_channel_secret: true,
      has_access_token: false,
      enabled: true,
      webhook_path: '/webhooks/line/line_chan_hub',
      created_at: minutesAgo(2_880),
      updated_at: minutesAgo(16),
    },
  ];
}

export function createDemoExternalChatGroups(): ExternalChatGroupRecord[] {
  return [
    {
      id: 'line_group_team',
      platform: 'line',
      external_group_id: 'Cdemo_team_group',
      chat_type: 'group',
      title: 'OpenSUI Team Group',
      default_project_id: 'proj_ops',
      multi_project: true,
      retention_days: 30,
      allowed_agent_ids: ['agent_kori', 'agent_mizu', 'agent_sora'],
      message_count: 37,
      last_message_at: minutesAgo(3),
      created_at: minutesAgo(4_000),
      updated_at: minutesAgo(3),
    },
    {
      id: 'line_group_parity',
      platform: 'line',
      external_group_id: 'Cdemo_parity_group',
      chat_type: 'group',
      title: 'Mobile Parity War Room',
      default_project_id: 'proj_parity',
      multi_project: false,
      retention_days: 14,
      allowed_agent_ids: ['agent_kori', 'agent_mizu'],
      message_count: 18,
      last_message_at: minutesAgo(22),
      created_at: minutesAgo(3_500),
      updated_at: minutesAgo(22),
    },
  ];
}

export function createDemoExternalChatMessages(): ExternalChatMessageRecord[] {
  return [
    {
      id: 'line_msg_1',
      group_id: 'line_group_team',
      external_message_id: 'evt_demo_1',
      sender_external_id: 'Uowner_demo',
      sender_display_name: 'Owner',
      sender_agent_id: null,
      message_type: 'text',
      content_text: '@mizu please check whether checkout is ready for the ERP pilot.',
      quoted_message_id: null,
      quote_token: null,
      mentions: ['Udemo_hub_bot'],
      created_at: minutesAgo(3),
    },
    {
      id: 'line_msg_2',
      group_id: 'line_group_team',
      external_message_id: 'evt_demo_2',
      sender_external_id: 'Ulead_demo',
      sender_display_name: 'Ploy',
      sender_agent_id: null,
      message_type: 'text',
      content_text: 'If unsure, ask before starting. This one touches production migration notes.',
      quoted_message_id: null,
      quote_token: null,
      mentions: [],
      created_at: minutesAgo(7),
    },
    {
      id: 'line_msg_3',
      group_id: 'line_group_team',
      external_message_id: 'evt_demo_3',
      sender_external_id: 'Uowner_demo',
      sender_display_name: 'Owner',
      sender_agent_id: null,
      message_type: 'text',
      content_text: 'checkout rollout status?',
      quoted_message_id: 'evt_demo_1',
      quote_token: 'quote_demo_1',
      mentions: [],
      created_at: minutesAgo(11),
    },
    {
      id: 'line_msg_4',
      group_id: 'line_group_parity',
      external_message_id: 'evt_demo_4',
      sender_external_id: 'Uowner_demo',
      sender_display_name: 'Owner',
      sender_agent_id: null,
      message_type: 'text',
      content_text: '@kori prepare the Login parity review when CI is green.',
      quoted_message_id: null,
      quote_token: null,
      mentions: ['Udemo_kori_bot'],
      created_at: minutesAgo(22),
    },
  ];
}

export function createDemoPendingChannelActions(): PendingChannelActionRecord[] {
  return [
    {
      id: 'line_action_pick',
      platform: 'line',
      channel_id: 'line_chan_hub',
      group_id: 'line_group_team',
      external_chat_id: 'Cdemo_team_group',
      agent_id: 'agent_mizu',
      requester_external_id: 'Uowner_demo',
      kind: 'pick_project',
      task_prompt: '@mizu please start the checkout investigation.',
      candidate_project_ids: ['proj_ops', 'proj_parity'],
      selected_project_id: null,
      attention_item_id: null,
      quote_token: null,
      status: 'PENDING',
      resolved_by: null,
      expires_at: minutesFromNow(58),
      created_at: minutesAgo(2),
      resolved_at: null,
    },
    {
      id: 'line_action_confirm',
      platform: 'line',
      channel_id: 'line_chan_dedicated',
      group_id: 'line_group_parity',
      external_chat_id: 'Cdemo_parity_group',
      agent_id: 'agent_kori',
      requester_external_id: 'Uowner_demo',
      kind: 'confirm_project_start',
      task_prompt: '@kori start the Login parity follow-up.',
      candidate_project_ids: ['proj_parity'],
      selected_project_id: 'proj_parity',
      attention_item_id: null,
      quote_token: null,
      status: 'PENDING',
      resolved_by: null,
      expires_at: minutesFromNow(55),
      created_at: minutesAgo(5),
      resolved_at: null,
    },
  ];
}
