import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  FlatList,
  KeyboardAvoidingView,
  Platform,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
} from 'react-native';
import { useLocalSearchParams, useRouter } from 'expo-router';
import { Ionicons } from '@expo/vector-icons';
import * as Haptics from 'expo-haptics';
import { SafeAreaView, useSafeAreaInsets } from 'react-native-safe-area-context';
import { useOpenSui } from '../../src/state/OpenSuiContext';
import { getCardShadow, getPalette, RADII, type SuiPalette } from '../../src/theme';
import { SuiDropletAvatar } from '../../src/components/SuiDropletAvatar';
import { DropletStudioModal } from '../../src/components/DropletStudioModal';
import { WorkspaceInspectorModal } from '../../src/components/WorkspaceInspectorModal';
import { PrReviewSheet } from '../../src/components/PrReviewSheet';
import type {
  AgentStatus,
  ChatMessage,
  MessageMode,
  PrReviewGuide,
} from '../../src/types';

function withAlpha(hex: string, alpha: number): string {
  const cleaned = hex.replace('#', '');
  const full =
    cleaned.length === 3
      ? cleaned
          .split('')
          .map((ch) => `${ch}${ch}`)
          .join('')
      : cleaned;
  if (full.length !== 6) return `rgba(14, 124, 168, ${alpha})`;
  const r = Number.parseInt(full.slice(0, 2), 16);
  const g = Number.parseInt(full.slice(2, 4), 16);
  const b = Number.parseInt(full.slice(4, 6), 16);
  if (Number.isNaN(r) || Number.isNaN(g) || Number.isNaN(b)) {
    return `rgba(14, 124, 168, ${alpha})`;
  }
  return `rgba(${r}, ${g}, ${b}, ${alpha})`;
}

function getStatusLabel(status: AgentStatus): string {
  switch (status) {
    case 'CODING':
      return 'Coding';
    case 'VERIFYING':
      return 'Verifying';
    case 'THINKING':
      return 'Thinking';
    case 'WAITING_FOR_CHILDREN':
      return 'Delegating';
    case 'NEEDS_REVIEW':
      return 'Needs Review';
    case 'ERROR':
      return 'Blocked';
    case 'PAUSED':
      return 'Resting';
    case 'IDLE':
    default:
      return 'Ready';
  }
}

function getRiskColors(
  riskLevel: PrReviewGuide['riskLevel'],
  palette: SuiPalette,
): { bg: string; fg: string; label: string } {
  if (riskLevel === 'high') {
    return { bg: palette.badSoft, fg: palette.bad, label: 'High risk' };
  }
  if (riskLevel === 'medium') {
    return { bg: palette.warnSoft, fg: palette.warn, label: 'Medium risk' };
  }
  return { bg: palette.goodSoft, fg: palette.good, label: 'Low risk' };
}

const ORBIT_COLORS = ['#42C2EC', '#8B74E8', '#38B27A'];

export default function ChatDetailScreen() {
  const router = useRouter();
  const insets = useSafeAreaInsets();
  const params = useLocalSearchParams<{ threadId?: string | string[] }>();
  const rawThreadId = Array.isArray(params.threadId) ? params.threadId[0] : params.threadId;

  const {
    themeMode,
    agents,
    threads,
    messagesByThread,
    workersByThread,
    attention,
    sendMessage,
    togglePlanMode,
    updateAgentDroplet,
    resolveAttention,
  } = useOpenSui();
  const palette = getPalette(themeMode);
  const cardShadow = getCardShadow(themeMode);

  const [selectedThreadId, setSelectedThreadId] = useState<string | null>(rawThreadId ?? null);
  const [draft, setDraft] = useState('');
  const [messageMode, setMessageMode] = useState<MessageMode>('steer');
  const [sending, setSending] = useState(false);
  const [inspectorOpen, setInspectorOpen] = useState(false);
  const [studioOpen, setStudioOpen] = useState(false);
  const [activePrGuide, setActivePrGuide] = useState<PrReviewGuide | null>(null);
  const [locallyResolvedPrs, setLocallyResolvedPrs] = useState<Record<string, 'approved' | 'rejected'>>({});

  const listRef = useRef<FlatList<ChatMessage>>(null);

  useEffect(() => {
    if (rawThreadId) {
      setSelectedThreadId(rawThreadId);
    }
  }, [rawThreadId]);

  const activeThread = useMemo(() => {
    const idToFind = selectedThreadId ?? rawThreadId;
    return threads.find((t) => t.id === idToFind) ?? threads[0] ?? null;
  }, [rawThreadId, selectedThreadId, threads]);

  const activeAgent = useMemo(
    () => (activeThread ? agents.find((a) => a.id === activeThread.agentId) ?? null : null),
    [activeThread, agents],
  );

  const agentThreads = useMemo(
    () => (activeAgent ? threads.filter((t) => t.agentId === activeAgent.id) : []),
    [activeAgent, threads],
  );

  const messages = useMemo(
    () => (activeThread ? messagesByThread[activeThread.id] ?? [] : []),
    [activeThread, messagesByThread],
  );

  const threadWorkers = useMemo(
    () => (activeThread ? workersByThread[activeThread.id] ?? [] : []),
    [activeThread, workersByThread],
  );

  const threadAttention = useMemo(
    () =>
      activeThread
        ? attention.filter(
            (item) =>
              item.threadId === activeThread.id ||
              (activeAgent !== null && item.agentId === activeAgent.id && !item.resolved),
          )
        : [],
    [activeAgent, activeThread, attention],
  );

  const activeWorkerCount = useMemo(
    () =>
      threadWorkers.filter(
        (w) => w.state === 'working' || w.state === 'waiting_for_children',
      ).length,
    [threadWorkers],
  );

  const orbitColors = useMemo(
    () => (activeWorkerCount > 0 ? ORBIT_COLORS.slice(0, Math.min(activeWorkerCount, 3)) : []),
    [activeWorkerCount],
  );

  const findAttentionForGuide = (guide: PrReviewGuide) =>
    attention.find(
      (item) => item.prGuide?.id === guide.id || item.prGuide?.prNumber === guide.prNumber,
    );

  const handlePrDecision = async (guide: PrReviewGuide, decision: 'approved' | 'rejected') => {
    void Haptics.notificationAsync(
      decision === 'approved'
        ? Haptics.NotificationFeedbackType.Success
        : Haptics.NotificationFeedbackType.Warning,
    );
    setLocallyResolvedPrs((prev) => ({ ...prev, [guide.id]: decision }));
    const match = findAttentionForGuide(guide);
    if (match && !match.resolved) {
      await resolveAttention(match.id, decision);
    }
    setActivePrGuide(null);
  };

  const handleSend = async () => {
    if (!activeThread || sending) return;
    const trimmed = draft.trim();
    if (!trimmed) return;
    setSending(true);
    setDraft('');
    void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Medium);
    try {
      await sendMessage(activeThread.id, trimmed, messageMode);
      requestAnimationFrame(() => {
        listRef.current?.scrollToEnd({ animated: true });
      });
    } finally {
      setSending(false);
    }
  };

  const handleTogglePlan = () => {
    if (!activeThread) return;
    void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Light);
    togglePlanMode(activeThread.id);
  };

  const renderMessage = ({ item }: { item: ChatMessage }) => {
    if (item.sender === 'system') {
      return (
        <View style={styles.systemRow}>
          <View
            style={[
              styles.systemPill,
              {
                backgroundColor: palette.surfaceSunken,
                borderColor: palette.border,
              },
            ]}
          >
            <Ionicons name="sparkles-outline" size={12} color={palette.ink3} />
            <Text style={[styles.systemText, { color: palette.ink2 }]}>{item.content}</Text>
          </View>
        </View>
      );
    }

    if (item.sender === 'user') {
      return (
        <View style={styles.userRow}>
          <View
            style={[
              styles.userBubble,
              {
                backgroundColor: palette.userBubble,
              },
            ]}
          >
            <Text style={[styles.userText, { color: palette.userInk }]}>{item.content}</Text>
            <Text
              style={[
                styles.userTime,
                {
                  color: 'rgba(248, 250, 252, 0.72)',
                },
              ]}
            >
              {item.createdAtLabel}
            </Text>
          </View>
        </View>
      );
    }

    const accent = item.accentColor ?? activeAgent?.droplet.primaryColor ?? palette.accent;
    const guide = item.prGuide;
    const matchedAttention = guide ? findAttentionForGuide(guide) : undefined;
    const prDecision = guide
      ? locallyResolvedPrs[guide.id] ??
        (matchedAttention?.resolved ? matchedAttention.resolution : undefined)
      : undefined;

    return (
      <View style={styles.agentMsgRow}>
        <View style={styles.agentMsgAvatar}>
          {activeAgent && (
            <SuiDropletAvatar
              droplet={{
                ...activeAgent.droplet,
                primaryColor: accent,
              }}
              status={activeAgent.status}
              size={30}
            />
          )}
        </View>
        <View style={styles.agentMsgColumn}>
          <View style={styles.senderMeta}>
            <View style={[styles.senderChip, { backgroundColor: withAlpha(accent, 0.16) }]}>
              <Text style={[styles.senderName, { color: accent }]}>{item.senderName}</Text>
            </View>
            <Text style={[styles.msgTime, { color: palette.ink3 }]}>{item.createdAtLabel}</Text>
          </View>

          <View
            style={[
              styles.agentBubble,
              cardShadow,
              {
                backgroundColor: withAlpha(accent, themeMode === 'onsen' ? 0.08 : 0.055),
                borderColor: withAlpha(accent, themeMode === 'onsen' ? 0.28 : 0.26),
              },
            ]}
          >
            <Text style={[styles.agentText, { color: palette.ink }]}>{item.content}</Text>

            {item.toolSummary && (
              <View
                style={[
                  styles.toolCard,
                  {
                    backgroundColor: palette.surface,
                    borderColor: palette.border,
                  },
                ]}
              >
                <Ionicons name="checkmark-circle" size={14} color={palette.good} />
                <Text style={[styles.toolText, { color: palette.ink2 }]} numberOfLines={2}>
                  {item.toolSummary}
                </Text>
              </View>
            )}

            {guide && (
              <View
                style={[
                  styles.prCard,
                  {
                    backgroundColor: palette.surface,
                    borderColor: palette.borderStrong,
                  },
                ]}
              >
                <View style={styles.prTopRow}>
                  <View style={[styles.prBadge, { backgroundColor: palette.accentSoft }]}>
                    <Ionicons name="git-pull-request-outline" size={13} color={palette.accent} />
                    <Text style={[styles.prBadgeText, { color: palette.accent }]}>
                      PR #{guide.prNumber}
                    </Text>
                  </View>
                  <View style={styles.diffStats}>
                    <Text style={[styles.addStat, { color: palette.good }]}>
                      +{guide.additions}
                    </Text>
                    <Text style={[styles.delStat, { color: palette.bad }]}>
                      -{guide.deletions}
                    </Text>
                  </View>
                </View>

                <Text style={[styles.prTitle, { color: palette.ink }]}>{guide.title}</Text>
                <Text style={[styles.prSummary, { color: palette.ink2 }]} numberOfLines={2}>
                  {guide.summary}
                </Text>

                <View style={styles.prMetaRow}>
                  <View
                    style={[
                      styles.riskPill,
                      { backgroundColor: getRiskColors(guide.riskLevel, palette).bg },
                    ]}
                  >
                    <Text
                      style={[
                        styles.riskPillText,
                        { color: getRiskColors(guide.riskLevel, palette).fg },
                      ]}
                    >
                      {getRiskColors(guide.riskLevel, palette).label}
                    </Text>
                  </View>
                  <Text style={[styles.prVerified, { color: palette.ink3 }]} numberOfLines={1}>
                    {guide.filesChanged} files · {guide.verifiedBy}
                  </Text>
                </View>

                <View style={styles.prActions}>
                  <Pressable
                    onPress={() => {
                      void Haptics.selectionAsync();
                      setActivePrGuide(guide);
                    }}
                    style={({ pressed }) => [
                      styles.prSecondaryBtn,
                      {
                        backgroundColor: palette.surface,
                        borderColor: palette.borderStrong,
                        opacity: pressed ? 0.72 : 1,
                      },
                    ]}
                  >
                    <Ionicons name="document-text-outline" size={14} color={palette.ink} />
                    <Text style={[styles.prSecondaryText, { color: palette.ink }]}>
                      60s Review Guide
                    </Text>
                  </Pressable>

                  {prDecision ? (
                    <View
                      style={[
                        styles.prResolvedPill,
                        {
                          backgroundColor:
                            prDecision === 'approved' ? palette.goodSoft : palette.badSoft,
                        },
                      ]}
                    >
                      <Ionicons
                        name={prDecision === 'approved' ? 'checkmark-circle' : 'close-circle'}
                        size={14}
                        color={prDecision === 'approved' ? palette.good : palette.bad}
                      />
                      <Text
                        style={[
                          styles.prResolvedText,
                          {
                            color: prDecision === 'approved' ? palette.good : palette.bad,
                          },
                        ]}
                      >
                        {prDecision === 'approved' ? 'Approved' : 'Rejected'}
                      </Text>
                    </View>
                  ) : (
                    <Pressable
                      onPress={() => {
                        void handlePrDecision(guide, 'approved');
                      }}
                      style={({ pressed }) => [
                        styles.prApproveBtn,
                        {
                          backgroundColor: palette.good,
                          opacity: pressed ? 0.8 : 1,
                        },
                      ]}
                    >
                      <Ionicons name="checkmark" size={15} color="#FFFFFF" />
                      <Text style={styles.prApproveText}>Approve</Text>
                    </Pressable>
                  )}
                </View>
              </View>
            )}
          </View>
        </View>
      </View>
    );
  };

  if (!activeThread || !activeAgent) {
    return (
      <SafeAreaView style={[styles.safe, { backgroundColor: palette.stage }]}>
        <View style={styles.emptyWrap}>
          <Text style={[styles.emptyText, { color: palette.ink2 }]}>Thread not found.</Text>
          <Pressable
            onPress={() => router.back()}
            style={[styles.emptyBackBtn, { backgroundColor: palette.accent }]}
          >
            <Text style={{ color: palette.accentText, fontWeight: '700' }}>Go Back</Text>
          </Pressable>
        </View>
        {/* 3D Sui Droplet Studio */}
      <DropletStudioModal
        visible={studioOpen}
        agent={activeAgent}
        onClose={() => setStudioOpen(false)}
        onSave={(agentId, droplet) => {
          updateAgentDroplet(agentId, droplet);
          setStudioOpen(false);
        }}
      />
    </SafeAreaView>
    );
  }

  const isPlanMode = activeThread.interactionMode === 'plan';
  const inspectorCount = threadWorkers.length + activeThread.touchedFiles.length;

  return (
    <SafeAreaView
      style={[styles.safe, { backgroundColor: palette.stage }]}
      edges={['top', 'left', 'right']}
    >
      {/* Subtle animated-feel backdrop bloom */}
      <View
        pointerEvents="none"
        style={[
          styles.backdropBloom,
          {
            backgroundColor: withAlpha(
              activeAgent.droplet.primaryColor,
              themeMode === 'onsen' ? 0.08 : 0.06,
            ),
          },
        ]}
      />

      {/* Bespoke Native Safe-Area Top Header (Web UI --shell chrome) */}
      <View
        style={[
          styles.topHeader,
          {
            backgroundColor: palette.shell,
            borderBottomColor: palette.border,
          },
        ]}
      >
        <View style={styles.headerRow}>
          <Pressable
            onPress={() => {
              void Haptics.selectionAsync();
              router.back();
            }}
            hitSlop={8}
            accessibilityLabel="Back to chats"
            style={({ pressed }) => [
              styles.backBtn,
              { opacity: pressed ? 0.6 : 1 },
            ]}
          >
            <Ionicons name="chevron-back" size={24} color={palette.accent} />
          </Pressable>

          <Pressable
            onPress={() => {
              void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Light);
              setStudioOpen(true);
            }}
            accessibilityLabel={`Customize ${activeAgent.name} in 3D Droplet Studio`}
            style={({ pressed }) => ({ opacity: pressed ? 0.72 : 1 })}
          >
            <SuiDropletAvatar
              droplet={activeAgent.droplet}
              status={activeAgent.status}
              size={36}
              orbitColors={orbitColors}
            />
          </Pressable>

          <View style={styles.headerMeta}>
            <Text style={[styles.headerName, { color: palette.ink }]} numberOfLines={1}>
              {activeAgent.name}
            </Text>
            <Text style={[styles.headerSub, { color: palette.ink3 }]} numberOfLines={1}>
              {getStatusLabel(activeAgent.status)} · {activeAgent.primaryModel}
            </Text>
          </View>

          <Pressable
            onPress={handleTogglePlan}
            style={({ pressed }) => [
              styles.planChip,
              {
                backgroundColor: isPlanMode ? palette.irisSoft : palette.surfaceSunken,
                borderColor: isPlanMode ? withAlpha(palette.iris, 0.45) : palette.border,
                opacity: pressed ? 0.72 : 1,
              },
            ]}
          >
            <Ionicons
              name={isPlanMode ? 'map' : 'flash'}
              size={12}
              color={isPlanMode ? palette.iris : palette.ink2}
            />
            <Text
              style={[
                styles.planChipText,
                { color: isPlanMode ? palette.iris : palette.ink2 },
              ]}
            >
              {isPlanMode ? 'Plan' : 'Act'}
            </Text>
          </Pressable>

          <Pressable
            onPress={() => {
              void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Light);
              setInspectorOpen(true);
            }}
            accessibilityLabel="Open Workspace Inspector"
            style={({ pressed }) => [
              styles.inspectorBtn,
              {
                backgroundColor: palette.surface,
                borderColor: palette.borderStrong,
                opacity: pressed ? 0.72 : 1,
              },
            ]}
          >
            <Ionicons name="layers-outline" size={17} color={palette.ink2} />
            {inspectorCount > 0 && (
              <View style={[styles.inspectorDot, { backgroundColor: palette.primary }]}>
                <Text style={[styles.inspectorDotText, { color: palette.onPrimary }]}>{Math.min(inspectorCount, 9)}</Text>
              </View>
            )}
          </Pressable>
        </View>

        {/* Thread Tabs Pill Bar */}
        <ScrollView
          horizontal
          showsHorizontalScrollIndicator={false}
          contentContainerStyle={styles.threadTabs}
        >
          {agentThreads.map((thread) => {
            const active = thread.id === activeThread.id;
            return (
              <Pressable
                key={thread.id}
                onPress={() => {
                  void Haptics.selectionAsync();
                  setSelectedThreadId(thread.id);
                }}
                style={({ pressed }) => [
                  styles.threadTab,
                  {
                    backgroundColor: active
                      ? palette.selected
                      : palette.surfaceSunken,
                    borderColor: active
                      ? palette.accentLine
                      : palette.border,
                    opacity: pressed ? 0.76 : 1,
                  },
                ]}
              >
                <Ionicons
                  name={thread.isMain ? 'chatbubble-ellipses-outline' : 'git-branch-outline'}
                  size={12}
                  color={active ? activeAgent.droplet.primaryColor : palette.ink3}
                />
                <Text
                  style={[
                    styles.threadTabText,
                    {
                      color: active ? palette.ink : palette.ink2,
                      fontWeight: active ? '700' : '500',
                    },
                  ]}
                  numberOfLines={1}
                >
                  {thread.isMain ? 'Main chat' : thread.title}
                </Text>
              </Pressable>
            );
          })}
        </ScrollView>
      </View>

      <KeyboardAvoidingView
        style={styles.flex}
        behavior={Platform.OS === 'ios' ? 'padding' : undefined}
        keyboardVerticalOffset={0}
      >
        {/* Chat Stream */}
        <FlatList
          ref={listRef}
          data={messages}
          keyExtractor={(item) => item.id}
          renderItem={renderMessage}
          contentContainerStyle={styles.listContent}
          keyboardDismissMode="interactive"
          keyboardShouldPersistTaps="handled"
          showsVerticalScrollIndicator={false}
          onContentSizeChange={() => {
            listRef.current?.scrollToEnd({ animated: false });
          }}
        />

        {/* Compact Delegated Subagents Strip */}
        {threadWorkers.length > 0 && (
          <Pressable
            onPress={() => {
              void Haptics.selectionAsync();
              setInspectorOpen(true);
            }}
            style={({ pressed }) => [
              styles.workersStrip,
              {
                backgroundColor: palette.surface,
                borderColor: palette.borderStrong,
                opacity: pressed ? 0.85 : 1,
              },
            ]}
          >
            <View style={[styles.workerIconBubble, { backgroundColor: palette.irisSoft }]}>
              <Ionicons name="hardware-chip-outline" size={14} color={palette.iris} />
            </View>
            <View style={styles.workerCopy}>
              <Text style={[styles.workerStripTitle, { color: palette.ink }]} numberOfLines={1}>
                {threadWorkers.length} delegated subagent{threadWorkers.length === 1 ? '' : 's'} ·{' '}
                {activeWorkerCount > 0 ? `${activeWorkerCount} running` : 'results ready'}
              </Text>
              <Text style={[styles.workerStripSub, { color: palette.ink3 }]} numberOfLines={1}>
                {threadWorkers
                  .map((w) => `${w.title} (${w.elapsedLabel})`)
                  .join(' · ')}
              </Text>
            </View>
            <View style={[styles.workerInspectChip, { backgroundColor: palette.accentSoft }]}>
              <Text style={[styles.workerInspectText, { color: palette.accent }]}>Inspect</Text>
            </View>
          </Pressable>
        )}

        {/* Native Bottom Composer */}
        <View
          style={[
            styles.composerContainer,
            {
              backgroundColor: palette.shell,
              borderTopColor: palette.border,
              paddingBottom: Math.max(insets.bottom, 10),
            },
          ]}
        >
          <View style={styles.composerTopBar}>
            <View
              style={[
                styles.modeToggleGroup,
                {
                  backgroundColor: palette.surfaceSunken,
                  borderColor: palette.border,
                },
              ]}
            >
              {(['steer', 'queue'] as const).map((modeOption) => {
                const selected = messageMode === modeOption;
                return (
                  <Pressable
                    key={modeOption}
                    onPress={() => {
                      void Haptics.selectionAsync();
                      setMessageMode(modeOption);
                    }}
                    style={[
                      styles.modeToggleBtn,
                      selected && {
                        backgroundColor: palette.selected,
                        borderColor: palette.border,
                        borderWidth: StyleSheet.hairlineWidth,
                        shadowColor: '#0F172A',
                        shadowOpacity: 0.08,
                        shadowRadius: 2,
                        shadowOffset: { width: 0, height: 1 },
                      },
                    ]}
                  >
                    <Ionicons
                      name={modeOption === 'steer' ? 'navigate-outline' : 'hourglass-outline'}
                      size={11}
                      color={selected ? palette.accent : palette.ink3}
                    />
                    <Text
                      style={[
                        styles.modeToggleText,
                        {
                          color: selected ? palette.ink : palette.ink3,
                          fontWeight: selected ? '700' : '500',
                        },
                      ]}
                    >
                      {modeOption === 'steer' ? 'Steer' : 'Queue'}
                    </Text>
                  </Pressable>
                );
              })}
            </View>

            <View style={styles.contextBadge}>
              <View style={[styles.branchPill, { backgroundColor: palette.surfaceSunken }]}>
                <Ionicons name="code-slash" size={10} color={palette.ink3} />
                <Text style={[styles.branchText, { color: palette.ink3 }]} numberOfLines={1}>
                  {activeThread.contextPercent}% ctx
                </Text>
              </View>
            </View>
          </View>

          <View style={styles.inputRow}>
            <TextInput
              value={draft}
              onChangeText={setDraft}
              placeholder={`Message ${activeAgent.name} (${isPlanMode ? 'plan only' : messageMode})...`}
              placeholderTextColor={palette.ink3}
              multiline
              maxLength={4000}
              style={[
                styles.input,
                {
                  backgroundColor: themeMode === 'onsen' ? palette.surfaceSunken : palette.surface,
                  color: palette.ink,
                  borderColor: palette.borderStrong,
                },
              ]}
            />
            <Pressable
              onPress={() => {
                void handleSend();
              }}
              disabled={!draft.trim() || sending}
              accessibilityLabel="Send message"
              style={({ pressed }) => [
                styles.sendBtn,
                {
                  backgroundColor: draft.trim() ? palette.primary : palette.surfaceSunken,
                  transform: [{ scale: pressed ? 0.94 : 1 }],
                },
              ]}
            >
              <Ionicons
                name="arrow-up"
                size={19}
                color={draft.trim() ? palette.onPrimary : palette.ink3}
              />
            </Pressable>
          </View>
        </View>
      </KeyboardAvoidingView>

      {/* Workspace Inspector Sheet (T3-Code style) */}
      <WorkspaceInspectorModal
        visible={inspectorOpen}
        onClose={() => setInspectorOpen(false)}
        thread={activeThread}
        workers={threadWorkers}
        attention={threadAttention}
        onOpenPrGuide={(guide) => {
          setInspectorOpen(false);
          setActivePrGuide(guide);
        }}
      />

      {/* 60-Second PR Review Sheet */}
      <PrReviewSheet
        visible={activePrGuide !== null}
        guide={activePrGuide}
        onClose={() => setActivePrGuide(null)}
        onDecision={(decision) => {
          if (activePrGuide) {
            void handlePrDecision(activePrGuide, decision);
          }
        }}
      />
      {/* 3D Sui Droplet Studio */}
      <DropletStudioModal
        visible={studioOpen}
        agent={activeAgent}
        onClose={() => setStudioOpen(false)}
        onSave={(agentId, droplet) => {
          updateAgentDroplet(agentId, droplet);
          setStudioOpen(false);
        }}
      />
    </SafeAreaView>
  );
}

const styles = StyleSheet.create({
  safe: {
    flex: 1,
  },
  flex: {
    flex: 1,
  },
  backdropBloom: {
    position: 'absolute',
    top: 120,
    right: -90,
    width: 240,
    height: 240,
    borderRadius: 120,
  },
  topHeader: {
    borderBottomWidth: StyleSheet.hairlineWidth,
    paddingTop: 4,
    paddingBottom: 8,
    gap: 8,
  },
  headerRow: {
    flexDirection: 'row',
    alignItems: 'center',
    paddingHorizontal: 10,
    gap: 8,
  },
  backBtn: {
    width: 32,
    height: 36,
    alignItems: 'center',
    justifyContent: 'center',
  },
  headerMeta: {
    flex: 1,
    gap: 1,
  },
  headerName: {
    fontSize: 16,
    fontWeight: '700',
  },
  headerSub: {
    fontSize: 11.5,
    fontWeight: '500',
  },
  planChip: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 4,
    paddingHorizontal: 9,
    paddingVertical: 5,
    borderRadius: RADII.control,
    borderWidth: 1,
  },
  planChipText: {
    fontSize: 12,
    fontWeight: '600',
  },
  inspectorBtn: {
    width: 34,
    height: 34,
    borderRadius: RADII.control,
    alignItems: 'center',
    justifyContent: 'center',
    borderWidth: 1,
    position: 'relative',
  },
  inspectorDot: {
    position: 'absolute',
    top: -4,
    right: -4,
    minWidth: 16,
    height: 16,
    borderRadius: RADII.chip,
    alignItems: 'center',
    justifyContent: 'center',
    paddingHorizontal: 3,
  },
  inspectorDotText: {
    fontSize: 9.5,
    fontWeight: '700',
  },
  threadTabs: {
    paddingHorizontal: 12,
    gap: 6,
  },
  threadTab: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 5,
    paddingHorizontal: 10,
    paddingVertical: 5,
    borderRadius: RADII.control,
    borderWidth: 1,
    maxWidth: 190,
  },
  threadTabText: {
    fontSize: 12,
  },
  listContent: {
    paddingHorizontal: 12,
    paddingVertical: 14,
    gap: 14,
  },
  systemRow: {
    alignItems: 'center',
    marginVertical: 2,
  },
  systemPill: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 5,
    paddingHorizontal: 10,
    paddingVertical: 5,
    borderRadius: RADII.chip,
    borderWidth: StyleSheet.hairlineWidth,
    maxWidth: '90%',
  },
  systemText: {
    fontSize: 11.5,
    fontWeight: '500',
    textAlign: 'center',
  },
  userRow: {
    alignItems: 'flex-end',
  },
  userBubble: {
    maxWidth: '82%',
    borderRadius: RADII.card,
    borderBottomRightRadius: 4,
    paddingHorizontal: 13,
    paddingVertical: 10,
    gap: 4,
  },
  userText: {
    fontSize: 14.5,
    lineHeight: 21,
  },
  userTime: {
    fontSize: 10.5,
    alignSelf: 'flex-end',
    fontWeight: '500',
  },
  agentMsgRow: {
    flexDirection: 'row',
    alignItems: 'flex-end',
    gap: 8,
  },
  agentMsgAvatar: {
    width: 30,
    paddingBottom: 2,
  },
  agentMsgColumn: {
    flex: 1,
    maxWidth: '88%',
    gap: 4,
  },
  senderMeta: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
    paddingLeft: 2,
  },
  senderChip: {
    paddingHorizontal: 6,
    paddingVertical: 1.5,
    borderRadius: RADII.chip,
  },
  senderName: {
    fontSize: 11,
    fontWeight: '600',
  },
  msgTime: {
    fontSize: 10.5,
    fontWeight: '400',
  },
  agentBubble: {
    borderRadius: RADII.card,
    borderBottomLeftRadius: 4,
    borderWidth: 1,
    paddingHorizontal: 13,
    paddingVertical: 10,
    gap: 9,
  },
  agentText: {
    fontSize: 14.5,
    lineHeight: 21,
  },
  toolCard: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 7,
    paddingHorizontal: 10,
    paddingVertical: 7,
    borderRadius: RADII.control,
    borderWidth: StyleSheet.hairlineWidth,
  },
  toolText: {
    flex: 1,
    fontSize: 12,
    fontFamily: Platform.OS === 'ios' ? 'Menlo' : 'monospace',
  },
  prCard: {
    borderRadius: RADII.inset,
    borderWidth: 1,
    padding: 12,
    gap: 8,
  },
  prTopRow: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
  },
  prBadge: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 4,
    paddingHorizontal: 7,
    paddingVertical: 2,
    borderRadius: RADII.chip,
  },
  prBadgeText: {
    fontSize: 11.5,
    fontWeight: '600',
  },
  diffStats: {
    flexDirection: 'row',
    gap: 6,
  },
  addStat: {
    fontSize: 12,
    fontWeight: '600',
    fontFamily: Platform.OS === 'ios' ? 'Menlo' : 'monospace',
  },
  delStat: {
    fontSize: 12,
    fontWeight: '600',
    fontFamily: Platform.OS === 'ios' ? 'Menlo' : 'monospace',
  },
  prTitle: {
    fontSize: 14,
    fontWeight: '600',
    lineHeight: 19,
  },
  prSummary: {
    fontSize: 12.5,
    lineHeight: 17.5,
  },
  prMetaRow: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 7,
  },
  riskPill: {
    paddingHorizontal: 7,
    paddingVertical: 2,
    borderRadius: RADII.chip,
  },
  riskPillText: {
    fontSize: 11,
    fontWeight: '500',
  },
  prVerified: {
    flex: 1,
    fontSize: 11.5,
    fontWeight: '400',
  },
  prActions: {
    flexDirection: 'row',
    gap: 8,
    marginTop: 2,
  },
  prSecondaryBtn: {
    flex: 1,
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'center',
    gap: 5,
    paddingVertical: 8,
    borderRadius: RADII.control,
    borderWidth: 1,
  },
  prSecondaryText: {
    fontSize: 12.5,
    fontWeight: '500',
  },
  prApproveBtn: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'center',
    gap: 4,
    paddingHorizontal: 13,
    paddingVertical: 8,
    borderRadius: RADII.control,
  },
  prApproveText: {
    color: '#FFFFFF',
    fontSize: 12.5,
    fontWeight: '600',
  },
  prResolvedPill: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 4,
    paddingHorizontal: 11,
    paddingVertical: 8,
    borderRadius: RADII.control,
  },
  prResolvedText: {
    fontSize: 12.5,
    fontWeight: '600',
  },
  workersStrip: {
    flexDirection: 'row',
    alignItems: 'center',
    marginHorizontal: 12,
    marginBottom: 8,
    paddingHorizontal: 11,
    paddingVertical: 9,
    borderRadius: RADII.inset,
    borderWidth: 1,
    gap: 9,
  },
  workerIconBubble: {
    width: 28,
    height: 28,
    borderRadius: RADII.control,
    alignItems: 'center',
    justifyContent: 'center',
  },
  workerCopy: {
    flex: 1,
    gap: 1,
  },
  workerStripTitle: {
    fontSize: 12.5,
    fontWeight: '600',
  },
  workerStripSub: {
    fontSize: 11,
    fontWeight: '400',
  },
  workerInspectChip: {
    paddingHorizontal: 9,
    paddingVertical: 5,
    borderRadius: RADII.control,
  },
  workerInspectText: {
    fontSize: 11.5,
    fontWeight: '600',
  },
  composerContainer: {
    borderTopWidth: StyleSheet.hairlineWidth,
    paddingHorizontal: 12,
    paddingTop: 8,
    gap: 8,
  },
  composerTopBar: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
  },
  modeToggleGroup: {
    flexDirection: 'row',
    padding: 2,
    borderRadius: RADII.inset,
    borderWidth: StyleSheet.hairlineWidth,
    gap: 2,
  },
  modeToggleBtn: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 4,
    paddingHorizontal: 10,
    paddingVertical: 4,
    borderRadius: 7,
  },
  modeToggleText: {
    fontSize: 11.5,
  },
  contextBadge: {
    flexDirection: 'row',
    alignItems: 'center',
  },
  branchPill: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 4,
    paddingHorizontal: 7,
    paddingVertical: 3,
    borderRadius: RADII.chip,
  },
  branchText: {
    fontSize: 11,
    fontWeight: '500',
  },
  inputRow: {
    flexDirection: 'row',
    alignItems: 'flex-end',
    gap: 8,
  },
  input: {
    flex: 1,
    minHeight: 38,
    maxHeight: 116,
    borderRadius: RADII.inset,
    borderWidth: 1,
    paddingHorizontal: 12,
    paddingTop: 9,
    paddingBottom: 9,
    fontSize: 14,
    lineHeight: 20,
  },
  sendBtn: {
    width: 38,
    height: 38,
    borderRadius: RADII.control,
    alignItems: 'center',
    justifyContent: 'center',
  },
  emptyWrap: {
    flex: 1,
    alignItems: 'center',
    justifyContent: 'center',
    gap: 14,
  },
  emptyText: {
    fontSize: 15,
    fontWeight: '600',
  },
  emptyBackBtn: {
    paddingHorizontal: 18,
    paddingVertical: 10,
    borderRadius: 999,
  },
});
