import type {
  ExternalChatGroupRecord,
  LineChannelRecord,
  PendingChannelActionRecord,
  ProjectStartConfirmationMode,
  ProjectSummary,
} from '../../types/protocol';

export const CONFIRMATION_MODE_LABELS: Record<ProjectStartConfirmationMode, string> = {
  always_confirm: 'Always confirm',
  confirm_when_unsure: 'Ask when unsure',
  auto_start: 'Auto-start',
};

export function confirmationModeLabel(mode: string | undefined): string {
  return CONFIRMATION_MODE_LABELS[(mode ?? 'always_confirm') as ProjectStartConfirmationMode] ?? 'Always confirm';
}

export function confirmationModeTone(mode: string | undefined): 'warn' | 'accent' | 'good' {
  if (mode === 'auto_start') return 'warn';
  if (mode === 'confirm_when_unsure') return 'accent';
  return 'good';
}

export function parseListInput(value: string): string[] {
  const seen = new Set<string>();
  return value
    .split(/[\n,]/)
    .map((item) => item.trim())
    .filter(Boolean)
    .filter((item) => {
      const key = item.toLowerCase();
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    });
}

export function joinListInput(value: string[] | undefined): string {
  return (value ?? []).join(', ');
}

export function projectAliases(project: ProjectSummary): string[] {
  const record = project as ProjectSummary & { routing_aliases?: string[]; routing_keywords?: string[] };
  return project.aliases ?? record.routing_aliases ?? record.routing_keywords ?? [];
}

export function projectTags(project: ProjectSummary): string[] {
  return project.tags ?? [];
}

export function projectBoundGroupCount(project: ProjectSummary, loadedCount?: number): number {
  return loadedCount ?? project.bound_group_count ?? project.bound_groups_count ?? 0;
}

export function projectActiveThreadCount(project: ProjectSummary, loadedCount?: number): number {
  return loadedCount ?? project.active_thread_count ?? 0;
}

export function lineSecretStored(channel: LineChannelRecord, kind: 'secret' | 'token'): boolean {
  if (kind === 'secret') return Boolean(channel.channel_secret_stored ?? channel.has_channel_secret);
  return Boolean(channel.channel_access_token_stored ?? channel.has_channel_access_token);
}

export function groupDeduplicatedMessageCount(group: ExternalChatGroupRecord): number {
  return group.deduplicated_message_count ?? group.deduped_message_count ?? group.message_count ?? 0;
}

export function pendingActionText(action: PendingChannelActionRecord): string {
  return action.summary ?? action.prompt ?? '';
}

export function pendingActionCandidates(action: PendingChannelActionRecord): string[] {
  const candidates = action.candidate_project_ids ?? [];
  return Array.from(new Set([...(action.project_id ? [action.project_id] : []), ...candidates]));
}

export function isPendingChannelAction(action: PendingChannelActionRecord): boolean {
  return !action.resolved_at && (!action.status || action.status === 'pending');
}

export function projectNameById(projects: ProjectSummary[], id: string | null | undefined): string {
  if (!id) return 'Choose project';
  return projects.find((project) => project.id === id)?.name ?? id;
}
