import React, { useMemo, useState } from 'react';
import {
  Modal,
  Platform,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  View,
} from 'react-native';
import { Ionicons } from '@expo/vector-icons';
import * as Haptics from 'expo-haptics';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { useOpenSui } from '../state/OpenSuiContext';
import { RADII, getPalette, type SuiPalette } from '../theme';
import type {
  AttentionItem,
  DelegatedWorker,
  MobileThread,
  PrReviewGuide,
} from '../types';

export interface WorkspaceInspectorModalProps {
  visible: boolean;
  onClose: () => void;
  thread: MobileThread | null;
  workers: DelegatedWorker[];
  attention: AttentionItem[];
  onOpenPrGuide?: (guide: PrReviewGuide) => void;
}

type InspectorTab = 'diff' | 'files' | 'checks';

const MONO_FONT = Platform.select({
  ios: 'Menlo',
  android: 'monospace',
  default: 'monospace',
});

function countDiffStats(diff: string): { additions: number; deletions: number } {
  let additions = 0;
  let deletions = 0;
  for (const line of diff.split('\n')) {
    if (line.startsWith('+') && !line.startsWith('+++')) {
      additions += 1;
    } else if (line.startsWith('-') && !line.startsWith('---')) {
      deletions += 1;
    }
  }
  return { additions, deletions };
}

function splitFilePath(filePath: string): { dir: string; file: string } {
  const idx = filePath.lastIndexOf('/');
  if (idx === -1) return { dir: '', file: filePath };
  return {
    dir: filePath.slice(0, idx + 1),
    file: filePath.slice(idx + 1),
  };
}

function getWorkerBadge(
  state: DelegatedWorker['state'],
  palette: SuiPalette,
): { label: string; bg: string; fg: string } {
  switch (state) {
    case 'working':
      return { label: 'Working', bg: palette.accentSoft, fg: palette.accent };
    case 'waiting_for_children':
      return { label: 'Waiting', bg: palette.warnSoft, fg: palette.warn };
    case 'result_available':
      return { label: 'Done', bg: palette.goodSoft, fg: palette.good };
    case 'failed':
      return { label: 'Failed', bg: palette.badSoft, fg: palette.bad };
  }
}

export function WorkspaceInspectorModal({
  visible,
  onClose,
  thread,
  workers,
  attention,
  onOpenPrGuide,
}: WorkspaceInspectorModalProps): React.JSX.Element {
  const { themeMode } = useOpenSui();
  const palette = getPalette(themeMode);
  const insets = useSafeAreaInsets();
  const [activeTab, setActiveTab] = useState<InspectorTab>('diff');

  const diffLines = useMemo(
    () => (thread?.unifiedDiff ? thread.unifiedDiff.split('\n') : []),
    [thread?.unifiedDiff],
  );
  const diffStats = useMemo(
    () => (thread?.unifiedDiff ? countDiffStats(thread.unifiedDiff) : { additions: 0, deletions: 0 }),
    [thread?.unifiedDiff],
  );

  const threadAttention = useMemo(
    () =>
      attention.filter(
        (item) => !item.resolved && (!thread || item.threadId === thread.id),
      ),
    [attention, thread],
  );

  const prGuideItem = useMemo(
    () => threadAttention.find((item) => item.prGuide !== undefined),
    [threadAttention],
  );

  const verifyCommands = useMemo(
    () =>
      workers
        .filter((w): w is DelegatedWorker & { verifyCommand: string } => Boolean(w.verifyCommand))
        .map((w) => ({ id: w.id, workerTitle: w.title, command: w.verifyCommand })),
    [workers],
  );

  const handleTabPress = (tab: InspectorTab): void => {
    if (tab === activeTab) return;
    void Haptics.selectionAsync();
    setActiveTab(tab);
  };

  return (
    <Modal
      visible={visible}
      animationType="slide"
      presentationStyle="pageSheet"
      onRequestClose={onClose}
    >
      <View
        style={[
          styles.root,
          {
            backgroundColor: palette.stage,
            paddingBottom: Math.max(insets.bottom, 16),
          },
        ]}
      >
        {/* Sheet grabber */}
        <View style={styles.grabberWrap}>
          <View style={[styles.grabber, { backgroundColor: palette.borderStrong }]} />
        </View>

        {/* Header */}
        <View style={[styles.header, { borderBottomColor: palette.border }]}>
          <View style={styles.headerText}>
            <Text style={[styles.headerTitle, { color: palette.ink }]} numberOfLines={1}>
              {thread?.title ?? 'Workspace Inspector'}
            </Text>
            <View style={styles.metaRow}>
              <View style={[styles.sandboxPill, { backgroundColor: palette.accentSoft }]}>
                <Ionicons name="shield-checkmark-outline" size={12} color={palette.accent} />
                <Text style={[styles.sandboxText, { color: palette.accent }]} numberOfLines={1}>
                  {thread?.sandboxTierLabel ?? 'Worktree Sandbox'}
                </Text>
              </View>
              {diffLines.length > 0 && (
                <Text style={[styles.statSummary, { color: palette.ink2 }]}>
                  <Text style={{ color: palette.good }}>+{diffStats.additions}</Text>
                  {' / '}
                  <Text style={{ color: palette.bad }}>-{diffStats.deletions}</Text>
                </Text>
              )}
            </View>
          </View>
          <Pressable
            onPress={onClose}
            accessibilityRole="button"
            accessibilityLabel="Close workspace inspector"
            style={({ pressed }) => [
              styles.closeButton,
              {
                backgroundColor: palette.surfaceSunken,
                opacity: pressed ? 0.7 : 1,
              },
            ]}
          >
            <Ionicons name="close" size={20} color={palette.ink} />
          </Pressable>
        </View>

        {/* Segmented tabs */}
        <View style={[styles.segmentTrack, { backgroundColor: palette.surfaceSunken }]}>
          {(
            [
              { id: 'diff', label: 'Diff', icon: 'git-compare-outline' },
              {
                id: 'files',
                label: `Files (${thread?.touchedFiles.length ?? 0})`,
                icon: 'document-text-outline',
              },
              {
                id: 'checks',
                label: `Checks (${workers.length})`,
                icon: 'checkmark-circle-outline',
              },
            ] as const
          ).map((tab) => {
            const selected = activeTab === tab.id;
            return (
              <Pressable
                key={tab.id}
                onPress={() => handleTabPress(tab.id)}
                accessibilityRole="tab"
                accessibilityState={{ selected }}
                style={[
                  styles.segmentItem,
                  selected && {
                    backgroundColor: palette.surface,
                    borderColor: palette.border,
                    borderWidth: 1,
                  },
                ]}
              >
                <Ionicons
                  name={tab.icon}
                  size={15}
                  color={selected ? palette.accent : palette.ink3}
                />
                <Text
                  style={[
                    styles.segmentLabel,
                    { color: selected ? palette.ink : palette.ink2 },
                  ]}
                  numberOfLines={1}
                >
                  {tab.label}
                </Text>
              </Pressable>
            );
          })}
        </View>

        {/* Optional quick PR guide shortcut */}
        {prGuideItem?.prGuide && onOpenPrGuide && (
          <Pressable
            onPress={() => {
              void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Light);
              if (prGuideItem.prGuide) {
                onOpenPrGuide(prGuideItem.prGuide);
              }
            }}
            style={({ pressed }) => [
              styles.prShortcut,
              {
                backgroundColor: palette.irisSoft,
                borderColor: palette.iris,
                opacity: pressed ? 0.85 : 1,
              },
            ]}
          >
            <View style={styles.prShortcutLeft}>
              <Ionicons name="sparkles" size={16} color={palette.iris} />
              <Text style={[styles.prShortcutText, { color: palette.iris }]} numberOfLines={1}>
                Open 60s PR Guide · #{prGuideItem.prGuide.prNumber}
              </Text>
            </View>
            <Ionicons name="chevron-forward" size={16} color={palette.iris} />
          </Pressable>
        )}

        {/* Tab content */}
        <ScrollView
          style={styles.body}
          contentContainerStyle={styles.bodyContent}
          showsVerticalScrollIndicator={false}
        >
          {activeTab === 'diff' && (
            diffLines.length === 0 ? (
              <EmptyState
                palette={palette}
                icon="git-branch-outline"
                title="No diff captured yet"
                subtitle="Changes edited in this worktree will appear here with line-by-line highlights."
              />
            ) : (
              <View
                style={[
                  styles.diffCard,
                  {
                    backgroundColor: palette.surface,
                    borderColor: palette.border,
                  },
                ]}
              >
                <ScrollView horizontal showsHorizontalScrollIndicator>
                  <View style={styles.diffInner}>
                    {diffLines.map((line, index) => {
                      const isFileHeader =
                        line.startsWith('diff --git') ||
                        line.startsWith('index ') ||
                        line.startsWith('--- ') ||
                        line.startsWith('+++ ');
                      const isHunk = line.startsWith('@@');
                      const isAdd = line.startsWith('+') && !line.startsWith('+++');
                      const isDel = line.startsWith('-') && !line.startsWith('---');

                      const bgColor = isAdd
                        ? palette.goodSoft
                        : isDel
                          ? palette.badSoft
                          : isHunk
                            ? palette.accentSoft
                            : isFileHeader
                              ? palette.surfaceSunken
                              : 'transparent';

                      const textColor = isAdd
                        ? palette.good
                        : isDel
                          ? palette.bad
                          : isHunk
                            ? palette.accent
                            : isFileHeader
                              ? palette.ink
                              : palette.ink2;

                      return (
                        <View
                          key={`${index}_${line.slice(0, 12)}`}
                          style={[styles.diffLineRow, { backgroundColor: bgColor }]}
                        >
                          <Text
                            style={[styles.diffLineNum, { color: palette.ink3 }]}
                          >
                            {String(index + 1).padStart(3, ' ')}
                          </Text>
                          <Text
                            style={[
                              styles.diffLineText,
                              { color: textColor },
                              isFileHeader && styles.diffHeaderBold,
                            ]}
                          >
                            {line.length > 0 ? line : ' '}
                          </Text>
                        </View>
                      );
                    })}
                  </View>
                </ScrollView>
              </View>
            )
          )}

          {activeTab === 'files' && (
            !thread ? (
              <EmptyState
                palette={palette}
                icon="folder-open-outline"
                title="No active thread selected"
                subtitle="Pick an agent thread to inspect its Git worktree and touched files."
              />
            ) : (
              <View style={styles.stackGap}>
                <View
                  style={[
                    styles.card,
                    { backgroundColor: palette.surface, borderColor: palette.border },
                  ]}
                >
                  <Text style={[styles.sectionEyebrow, { color: palette.ink3 }]}>
                    WORKTREE METADATA
                  </Text>
                  <MetaRow palette={palette} label="Repo path" value={thread.repoPath || '—'} mono />
                  <MetaRow palette={palette} label="Branch" value={thread.worktreeBranch} mono />
                  <MetaRow
                    palette={palette}
                    label="HEAD SHA"
                    value={thread.gitHeadSha ? thread.gitHeadSha.slice(0, 12) : '—'}
                    mono
                  />
                  <MetaRow
                    palette={palette}
                    label="Context"
                    value={`${thread.contextPercent}% used`}
                  />
                </View>

                <View
                  style={[
                    styles.card,
                    { backgroundColor: palette.surface, borderColor: palette.border },
                  ]}
                >
                  <Text style={[styles.sectionEyebrow, { color: palette.ink3 }]}>
                    TOUCHED FILES ({thread.touchedFiles.length})
                  </Text>
                  {thread.touchedFiles.length === 0 ? (
                    <Text style={[styles.mutedBody, { color: palette.ink3 }]}>
                      No modified files recorded yet.
                    </Text>
                  ) : (
                    thread.touchedFiles.map((filePath, idx) => {
                      const { dir, file } = splitFilePath(filePath);
                      return (
                        <View
                          key={filePath}
                          style={[
                            styles.fileRow,
                            idx > 0 && { borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: palette.border },
                          ]}
                        >
                          <Ionicons
                            name="document-outline"
                            size={16}
                            color={palette.accent}
                            style={styles.fileIcon}
                          />
                          <View style={styles.fileTextWrap}>
                            <Text style={[styles.fileName, { color: palette.ink }]}>{file}</Text>
                            {dir.length > 0 && (
                              <Text
                                style={[styles.fileDir, { color: palette.ink3 }]}
                                numberOfLines={1}
                              >
                                {dir}
                              </Text>
                            )}
                          </View>
                        </View>
                      );
                    })
                  )}
                </View>
              </View>
            )
          )}

          {activeTab === 'checks' && (
            <View style={styles.stackGap}>
              {workers.length === 0 ? (
                <EmptyState
                  palette={palette}
                  icon="layers-outline"
                  title="No delegated checks running"
                  subtitle="Subagents spawned for verification or cross-model review will show up here."
                />
              ) : (
                workers.map((worker) => {
                  const badge = getWorkerBadge(worker.state, palette);
                  return (
                    <View
                      key={worker.id}
                      style={[
                        styles.card,
                        { backgroundColor: palette.surface, borderColor: palette.border },
                      ]}
                    >
                      <View style={styles.workerTop}>
                        <View style={styles.workerTitleWrap}>
                          <Text style={[styles.workerTitle, { color: palette.ink }]}>
                            {worker.title}
                          </Text>
                          <Text style={[styles.workerMeta, { color: palette.ink3 }]}>
                            {worker.provider} · {worker.model}
                          </Text>
                        </View>
                        <View style={[styles.statusBadge, { backgroundColor: badge.bg }]}>
                          <Text style={[styles.statusBadgeText, { color: badge.fg }]}>
                            {badge.label}
                          </Text>
                        </View>
                      </View>

                      <View style={styles.pillRow}>
                        <View style={[styles.smallPill, { backgroundColor: palette.surfaceSunken }]}>
                          <Text style={[styles.smallPillText, { color: palette.ink2 }]}>
                            {worker.role}
                          </Text>
                        </View>
                        <View style={[styles.smallPill, { backgroundColor: palette.surfaceSunken }]}>
                          <Text style={[styles.smallPillText, { color: palette.ink2 }]}>
                            {worker.isolation}
                          </Text>
                        </View>
                        <View style={[styles.smallPill, { backgroundColor: palette.surfaceSunken }]}>
                          <Text style={[styles.smallPillText, { color: palette.ink2 }]}>
                            {worker.elapsedLabel}
                          </Text>
                        </View>
                      </View>

                      <Text style={[styles.workerSummary, { color: palette.ink2 }]}>
                        {worker.summary}
                      </Text>
                    </View>
                  );
                })
              )}

              {verifyCommands.length > 0 && (
                <View
                  style={[
                    styles.terminalCard,
                    { backgroundColor: palette.terminalBg },
                  ]}
                >
                  <View style={styles.terminalHeader}>
                    <Ionicons name="terminal-outline" size={14} color={palette.terminalText} />
                    <Text style={[styles.terminalLabel, { color: palette.terminalText }]}>
                      VERIFY COMMANDS
                    </Text>
                  </View>
                  {verifyCommands.map((entry) => (
                    <View key={entry.id} style={styles.terminalEntry}>
                      <Text style={[styles.terminalSub, { color: 'rgba(221, 240, 252, 0.62)' }]}>
                        # {entry.workerTitle}
                      </Text>
                      <Text
                        selectable
                        style={[styles.terminalCommand, { color: palette.terminalText }]}
                      >
                        $ {entry.command}
                      </Text>
                    </View>
                  ))}
                </View>
              )}
            </View>
          )}
        </ScrollView>
      </View>
    </Modal>
  );
}

function MetaRow({
  palette,
  label,
  value,
  mono = false,
}: {
  palette: SuiPalette;
  label: string;
  value: string;
  mono?: boolean;
}): React.JSX.Element {
  return (
    <View style={styles.metaLine}>
      <Text style={[styles.metaLabel, { color: palette.ink3 }]}>{label}</Text>
      <Text
        selectable
        style={[
          styles.metaValue,
          { color: palette.ink },
          mono && { fontFamily: MONO_FONT, fontSize: 12 },
        ]}
        numberOfLines={2}
      >
        {value}
      </Text>
    </View>
  );
}

function EmptyState({
  palette,
  icon,
  title,
  subtitle,
}: {
  palette: SuiPalette;
  icon: React.ComponentProps<typeof Ionicons>['name'];
  title: string;
  subtitle: string;
}): React.JSX.Element {
  return (
    <View
      style={[
        styles.emptyCard,
        { backgroundColor: palette.surface, borderColor: palette.border },
      ]}
    >
      <Ionicons name={icon} size={28} color={palette.ink3} />
      <Text style={[styles.emptyTitle, { color: palette.ink }]}>{title}</Text>
      <Text style={[styles.emptySubtitle, { color: palette.ink2 }]}>{subtitle}</Text>
    </View>
  );
}

const styles = StyleSheet.create({
  root: {
    flex: 1,
  },
  grabberWrap: {
    alignItems: 'center',
    paddingTop: 10,
    paddingBottom: 4,
  },
  grabber: {
    width: 40,
    height: 4,
    borderRadius: 2,
  },
  header: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
    paddingHorizontal: 18,
    paddingVertical: 12,
    borderBottomWidth: StyleSheet.hairlineWidth,
    gap: 12,
  },
  headerText: {
    flex: 1,
    gap: 6,
  },
  headerTitle: {
    fontSize: 18,
    fontWeight: '700',
    letterSpacing: -0.3,
  },
  metaRow: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 10,
    flexWrap: 'wrap',
  },
  sandboxPill: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 4,
    paddingHorizontal: 7,
    paddingVertical: 2.5,
    borderRadius: RADII.chip,
  },
  sandboxText: {
    fontSize: 11,
    fontWeight: '500',
  },
  statSummary: {
    fontSize: 12,
    fontWeight: '600',
    fontFamily: MONO_FONT,
  },
  closeButton: {
    width: 34,
    height: 34,
    borderRadius: RADII.control,
    alignItems: 'center',
    justifyContent: 'center',
  },
  segmentTrack: {
    flexDirection: 'row',
    marginHorizontal: 16,
    marginTop: 12,
    marginBottom: 10,
    padding: 3,
    borderRadius: RADII.inset,
    gap: 3,
  },
  segmentItem: {
    flex: 1,
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'center',
    gap: 5,
    paddingVertical: 8,
    paddingHorizontal: 6,
    borderRadius: 7,
  },
  segmentLabel: {
    fontSize: 12.5,
    fontWeight: '600',
  },
  prShortcut: {
    marginHorizontal: 16,
    marginBottom: 8,
    paddingHorizontal: 12,
    paddingVertical: 9,
    borderRadius: RADII.inset,
    borderWidth: 1,
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
  },
  prShortcutLeft: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    flex: 1,
  },
  prShortcutText: {
    fontSize: 13,
    fontWeight: '600',
  },
  body: {
    flex: 1,
  },
  bodyContent: {
    paddingHorizontal: 16,
    paddingTop: 6,
    paddingBottom: 24,
  },
  stackGap: {
    gap: 12,
  },
  card: {
    borderRadius: RADII.card,
    borderWidth: 1,
    padding: 14,
    gap: 10,
  },
  sectionEyebrow: {
    fontSize: 12,
    fontWeight: '600',
    letterSpacing: 0,
  },
  diffCard: {
    borderRadius: RADII.inset,
    borderWidth: 1,
    overflow: 'hidden',
  },
  diffInner: {
    paddingVertical: 8,
    minWidth: '100%',
  },
  diffLineRow: {
    flexDirection: 'row',
    paddingHorizontal: 10,
    paddingVertical: 1.5,
  },
  diffLineNum: {
    fontFamily: MONO_FONT,
    fontSize: 11,
    width: 30,
    marginRight: 8,
    textAlign: 'right',
  },
  diffLineText: {
    fontFamily: MONO_FONT,
    fontSize: 11.5,
    lineHeight: 17,
  },
  diffHeaderBold: {
    fontWeight: '700',
  },
  metaLine: {
    flexDirection: 'row',
    justifyContent: 'space-between',
    alignItems: 'flex-start',
    gap: 12,
  },
  metaLabel: {
    fontSize: 13,
    fontWeight: '500',
  },
  metaValue: {
    flex: 1,
    fontSize: 13,
    fontWeight: '600',
    textAlign: 'right',
  },
  mutedBody: {
    fontSize: 13,
  },
  fileRow: {
    flexDirection: 'row',
    alignItems: 'center',
    paddingVertical: 9,
  },
  fileIcon: {
    marginRight: 10,
  },
  fileTextWrap: {
    flex: 1,
  },
  fileName: {
    fontSize: 14,
    fontWeight: '600',
  },
  fileDir: {
    fontSize: 11.5,
    fontFamily: MONO_FONT,
    marginTop: 1,
  },
  workerTop: {
    flexDirection: 'row',
    alignItems: 'flex-start',
    justifyContent: 'space-between',
    gap: 10,
  },
  workerTitleWrap: {
    flex: 1,
    gap: 2,
  },
  workerTitle: {
    fontSize: 15,
    fontWeight: '700',
  },
  workerMeta: {
    fontSize: 12,
    fontFamily: MONO_FONT,
  },
  statusBadge: {
    paddingHorizontal: 7,
    paddingVertical: 2.5,
    borderRadius: RADII.chip,
  },
  statusBadgeText: {
    fontSize: 11,
    fontWeight: '600',
  },
  pillRow: {
    flexDirection: 'row',
    flexWrap: 'wrap',
    gap: 6,
  },
  smallPill: {
    paddingHorizontal: 7,
    paddingVertical: 2.5,
    borderRadius: RADII.chip,
  },
  smallPillText: {
    fontSize: 11.5,
    fontWeight: '500',
  },
  workerSummary: {
    fontSize: 13,
    lineHeight: 19,
  },
  terminalCard: {
    borderRadius: RADII.inset,
    padding: 13,
    gap: 10,
  },
  terminalHeader: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
  },
  terminalLabel: {
    fontSize: 11,
    fontWeight: '700',
    letterSpacing: 0.7,
    opacity: 0.8,
  },
  terminalEntry: {
    gap: 3,
  },
  terminalSub: {
    fontFamily: MONO_FONT,
    fontSize: 11,
  },
  terminalCommand: {
    fontFamily: MONO_FONT,
    fontSize: 12,
    lineHeight: 18,
  },
  emptyCard: {
    borderRadius: 18,
    borderWidth: 1,
    padding: 28,
    alignItems: 'center',
    gap: 8,
  },
  emptyTitle: {
    fontSize: 15,
    fontWeight: '700',
  },
  emptySubtitle: {
    fontSize: 13,
    lineHeight: 19,
    textAlign: 'center',
  },
});
