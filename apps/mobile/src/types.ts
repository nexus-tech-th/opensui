export type ThemeMode = 'day' | 'onsen' | 'clean';

export type ConnectionMode = 'demo' | 'live';

export type AgentStatus =
  | 'IDLE'
  | 'THINKING'
  | 'CODING'
  | 'VERIFYING'
  | 'WAITING_FOR_CHILDREN'
  | 'NEEDS_REVIEW'
  | 'PAUSED'
  | 'ERROR';

export type AttentionKind =
  | 'DIFF_APPROVAL'
  | 'COMMAND_APPROVAL'
  | 'PR_REVIEW'
  | 'DEVICE_PAIRING'
  | 'SECRET_REQUIRED'
  | 'QUESTION';

export type MessageMode = 'queue' | 'steer';

export type InteractionMode = 'default' | 'plan';

export type DropletShape =
  | 'classic_tear'
  | 'chubby_mochi'
  | 'aqua_jellyfish'
  | 'rain_spirit'
  | 'sui_dragon_chibi';

export interface DropletVisual {
  primaryColor: string;
  coreColor: string;
  material: 'aqua_glass' | 'jelly_slime' | 'plush_felt' | 'cyber_mercury';
  shape?: DropletShape;
  accessory?: 'none' | 'glasses' | 'headphones' | 'leaf';
}

export interface MobileAgent {
  id: string;
  name: string;
  roleTitle: string;
  provider: string;
  primaryModel: string;
  status: AgentStatus;
  pinned: boolean;
  folder: string;
  droplet: DropletVisual;
  unreadCount: number;
  lastActivityLabel: string;
  lastMessagePreview: string;
}

export interface MobileThread {
  id: string;
  agentId: string;
  title: string;
  isMain: boolean;
  repoPath: string;
  worktreeBranch: string;
  gitHeadSha: string;
  contextPercent: number;
  interactionMode: InteractionMode;
  sandboxTierLabel: string;
  unifiedDiff?: string;
  touchedFiles: string[];
}

export interface DelegatedWorker {
  id: string;
  threadId: string;
  title: string;
  provider: string;
  model: string;
  role: 'Implementation' | 'Review' | 'Research';
  isolation: 'Worktree' | 'Shared';
  targetPaths: string[];
  state: 'working' | 'waiting_for_children' | 'result_available' | 'failed';
  elapsedLabel: string;
  summary: string;
  verifyCommand?: string;
}

export interface PrReviewGuide {
  id: string;
  prNumber: number;
  repo: string;
  title: string;
  summary: string;
  additions: number;
  deletions: number;
  filesChanged: number;
  verifiedBy: string;
  riskLevel: 'low' | 'medium' | 'high';
  expectedHeadSha: string;
  checklist: string[];
  unifiedDiff: string;
}

export interface ChatMessage {
  id: string;
  threadId: string;
  sender: 'user' | 'agent' | 'system';
  senderName: string;
  accentColor?: string;
  createdAtLabel: string;
  content: string;
  toolSummary?: string;
  prGuide?: PrReviewGuide;
}

export interface AttentionItem {
  id: string;
  kind: AttentionKind;
  agentId: string;
  agentName: string;
  threadId?: string;
  title: string;
  summary: string;
  createdAtLabel: string;
  resolved: boolean;
  resolution?: 'approved' | 'rejected' | 'submitted';
  commandPreview?: string;
  sasCode?: string;
  prGuide?: PrReviewGuide;
}

export interface MissionItem {
  id: string;
  title: string;
  kind: string;
  status: 'running' | 'needs_review' | 'completed';
  progressPercent: number;
  completedSteps: number;
  totalSteps: number;
  leadAgentName: string;
  leadColor: string;
  activeLayer: string;
  verificationSummary: string;
}

export interface ProviderQuota {
  id: string;
  provider: string;
  accountLabel: string;
  usedPercent: number;
  humanReservePercent: number;
  resetLabel: string;
  burnRateLabel: string;
  todayCostUsd: number;
  color: string;
}

export interface ConnectionSettings {
  mode: ConnectionMode;
  daemonUrl: string;
  hasToken: boolean;
  daemonVersion?: string;
  reachable: boolean;
  lastCheckedLabel?: string;
  errorNote?: string;
}

export interface OpenSuiContextValue {
  themeMode: ThemeMode;
  setThemeMode: (mode: ThemeMode) => void;
  connection: ConnectionSettings;
  agents: MobileAgent[];
  threads: MobileThread[];
  messagesByThread: Record<string, ChatMessage[]>;
  workersByThread: Record<string, DelegatedWorker[]>;
  attention: AttentionItem[];
  missions: MissionItem[];
  quotas: ProviderQuota[];
  refreshing: boolean;
  refreshAll: () => Promise<void>;
  sendMessage: (threadId: string, content: string, mode: MessageMode) => Promise<void>;
  togglePlanMode: (threadId: string) => void;
  updateAgentDroplet: (agentId: string, droplet: DropletVisual) => void;
  resolveAttention: (id: string, decision: 'approved' | 'rejected', secretValue?: string) => Promise<void>;
  connectToDaemon: (url: string, bearerToken: string) => Promise<{ ok: boolean; message: string }>;
  disconnectToDemo: () => Promise<void>;
  applyPairingPayload: (rawQr: string) => Promise<{ ok: boolean; message: string }>;
}
