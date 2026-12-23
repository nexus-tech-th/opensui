import React, { useMemo, useState } from 'react';
import {
  Platform,
  Pressable,
  RefreshControl,
  ScrollView,
  StyleSheet,
  Text,
  View,
} from 'react-native';
import { useRouter } from 'expo-router';
import { Ionicons } from '@expo/vector-icons';
import * as Haptics from 'expo-haptics';
import { SafeAreaView, useSafeAreaInsets } from 'react-native-safe-area-context';
import { useOpenSui } from '../../src/state/OpenSuiContext';
import { getCardShadow, getPalette, RADII, type SuiPalette } from '../../src/theme';
import { SuiDropletAvatar } from '../../src/components/SuiDropletAvatar';
import { SuiDroplet3D } from '../../src/components/SuiDroplet3D';
import { DropletStudioModal } from '../../src/components/DropletStudioModal';
import type { AgentStatus, MobileAgent, MobileThread } from '../../src/types';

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

function getStatusMeta(
  status: AgentStatus,
  palette: SuiPalette,
): { label: string; color: string; dot: string; bg: string } {
  switch (status) {
    case 'CODING':
      return { label: 'Coding', color: palette.accent, dot: palette.accentDot, bg: palette.accentSoft };
    case 'VERIFYING':
      return { label: 'Verifying', color: palette.iris, dot: palette.irisDot, bg: palette.irisSoft };
    case 'THINKING':
      return { label: 'Thinking', color: palette.accent, dot: palette.accentDot, bg: palette.accentSoft };
    case 'WAITING_FOR_CHILDREN':
      return { label: 'Delegating', color: palette.iris, dot: palette.irisDot, bg: palette.irisSoft };
    case 'NEEDS_REVIEW':
      return { label: 'Needs You', color: palette.warn, dot: palette.warnDot, bg: palette.warnSoft };
    case 'ERROR':
      return { label: 'Blocked', color: palette.bad, dot: palette.badDot, bg: palette.badSoft };
    case 'PAUSED':
      return { label: 'Resting', color: palette.ink3, dot: palette.ink3, bg: palette.surfaceSunken };
    case 'IDLE':
    default:
      return { label: 'Ready', color: palette.good, dot: palette.goodDot, bg: palette.goodSoft };
  }
}

function isWorkingStatus(status: AgentStatus): boolean {
  return (
    status === 'CODING' ||
    status === 'VERIFYING' ||
    status === 'THINKING' ||
    status === 'WAITING_FOR_CHILDREN' ||
    status === 'NEEDS_REVIEW'
  );
}

const ORBIT_PALETTE = ['#42C2EC', '#8B74E8', '#38B27A'];

export default function ChatsScreen() {
  const router = useRouter();
  const insets = useSafeAreaInsets();
  const {
    themeMode,
    setThemeMode,
    connection,
    agents,
    threads,
    workersByThread,
    attention,
    refreshing,
    refreshAll,
    updateAgentDroplet,
  } = useOpenSui();
  const palette = getPalette(themeMode);
  const cardShadow = getCardShadow(themeMode);
  const [heroAgentId, setHeroAgentId] = useState<string | null>(null);
  const [studioAgentId, setStudioAgentId] = useState<string | null>(null);

  const heroAgent = useMemo(
    () => agents.find((a) => a.id === heroAgentId) ?? agents[0] ?? null,
    [agents, heroAgentId],
  );
  const studioAgent = useMemo(
    () => (studioAgentId ? agents.find((a) => a.id === studioAgentId) ?? null : null),
    [agents, studioAgentId],
  );

  const pendingAttention = useMemo(
    () => attention.filter((item) => !item.resolved),
    [attention],
  );

  const mainThreadByAgent = useMemo(() => {
    const map: Record<string, MobileThread> = {};
    for (const thread of threads) {
      if (!map[thread.agentId] || thread.isMain) {
        map[thread.agentId] = thread;
      }
    }
    return map;
  }, [threads]);

  const activeWorkerCountByAgent = useMemo(() => {
    const counts: Record<string, number> = {};
    for (const thread of threads) {
      const workers = workersByThread[thread.id] ?? [];
      const active = workers.filter(
        (w) => w.state === 'working' || w.state === 'waiting_for_children',
      ).length;
      counts[thread.agentId] = (counts[thread.agentId] ?? 0) + active;
    }
    return counts;
  }, [threads, workersByThread]);

  const workingAgents = useMemo(
    () => agents.filter((agent) => isWorkingStatus(agent.status)),
    [agents],
  );
  const pinnedAgents = useMemo(() => agents.filter((agent) => agent.pinned), [agents]);
  const teamAgents = useMemo(() => agents.filter((agent) => !agent.pinned), [agents]);

  const openAgentChat = (agent: MobileAgent) => {
    const target = mainThreadByAgent[agent.id];
    if (!target) return;
    void Haptics.selectionAsync();
    router.push({ pathname: '/chat/[threadId]', params: { threadId: target.id } });
  };

  const toggleTheme = () => {
    void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Light);
    setThemeMode(themeMode === 'day' ? 'onsen' : themeMode === 'onsen' ? 'clean' : 'day');
  };

  const openAttention = () => {
    void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Light);
    router.navigate('/(tabs)/attention');
  };

  const bottomPadding = (Platform.OS === 'ios' ? 78 : 84) + insets.bottom;

  const renderAgentRow = (agent: MobileAgent, isLast: boolean) => {
    const statusMeta = getStatusMeta(agent.status, palette);
    const activeWorkers = activeWorkerCountByAgent[agent.id] ?? 0;
    const orbitColors =
      activeWorkers > 0 ? ORBIT_PALETTE.slice(0, Math.min(activeWorkers, 3)) : [];
    const threadCount = threads.filter((t) => t.agentId === agent.id).length;

    return (
      <Pressable
        key={agent.id}
        onPress={() => openAgentChat(agent)}
        style={({ pressed }) => [
          styles.agentRow,
          {
            backgroundColor: pressed ? palette.surfaceSunken : 'transparent',
            borderBottomWidth: isLast ? 0 : StyleSheet.hairlineWidth,
            borderBottomColor: palette.border,
          },
        ]}
      >
        <View style={styles.avatarWrap}>
          <SuiDropletAvatar
            droplet={agent.droplet}
            status={agent.status}
            size={52}
            orbitColors={orbitColors}
          />
          <View
            style={[
              styles.statusDot,
              {
                backgroundColor: statusMeta.dot,
                borderColor: palette.surface,
              },
            ]}
          />
        </View>

        <View style={styles.agentBody}>
          <View style={styles.agentTopLine}>
            <View style={styles.nameCluster}>
              <Text style={[styles.agentName, { color: palette.ink }]} numberOfLines={1}>
                {agent.name}
              </Text>
              <View style={[styles.folderPill, { backgroundColor: palette.surfaceSunken, borderColor: palette.border }]}>
                <Text
                  style={[styles.folderPillText, { color: palette.ink2 }]}
                  numberOfLines={1}
                >
                  {agent.folder}
                </Text>
              </View>
            </View>
            <Text style={[styles.timestamp, { color: palette.ink3 }]}>
              {agent.lastActivityLabel}
            </Text>
          </View>

          <View style={styles.roleLine}>
            <Text style={[styles.roleText, { color: palette.ink2 }]} numberOfLines={1}>
              {agent.roleTitle}
            </Text>
            <View style={[styles.statusBadge, { backgroundColor: statusMeta.bg }]}>
              <Text style={[styles.statusBadgeText, { color: statusMeta.color }]}>
                {statusMeta.label}
              </Text>
            </View>
          </View>

          <View style={styles.previewLine}>
            <Text style={[styles.previewText, { color: palette.ink3 }]} numberOfLines={1}>
              {agent.lastMessagePreview}
            </Text>
            <View style={styles.trailingMeta}>
              {threadCount > 1 && (
                <View style={[styles.threadCountPill, { backgroundColor: palette.surfaceSunken }]}>
                  <Ionicons name="git-branch-outline" size={10} color={palette.ink3} />
                  <Text style={[styles.threadCountText, { color: palette.ink3 }]}>
                    {threadCount}
                  </Text>
                </View>
              )}
              {agent.unreadCount > 0 && (
                <View style={[styles.unreadBadge, { backgroundColor: palette.primary }]}>
                  <Text style={[styles.unreadText, { color: palette.onPrimary }]}>{agent.unreadCount}</Text>
                </View>
              )}
              <Ionicons name="chevron-forward" size={15} color={palette.ink3} />
            </View>
          </View>
        </View>
      </Pressable>
    );
  };

  return (
    <SafeAreaView style={[styles.safe, { backgroundColor: palette.stage }]} edges={['top', 'left', 'right']}>
      {/* Whisper of moving water matching Web UI .water-backdrop (quiet on Paper/clean) */}
      {themeMode !== 'clean' && (
        <>
          <View
            pointerEvents="none"
            style={[
              styles.ambientBlobTop,
              {
                backgroundColor:
                  themeMode === 'onsen'
                    ? 'rgba(56, 189, 248, 0.06)'
                    : 'rgba(34, 211, 238, 0.065)',
              },
            ]}
          />
          <View
            pointerEvents="none"
            style={[
              styles.ambientBlobRight,
              {
                backgroundColor:
                  themeMode === 'onsen'
                    ? 'rgba(129, 140, 248, 0.05)'
                    : 'rgba(129, 140, 248, 0.045)',
              },
            ]}
          />
        </>
      )}

      <ScrollView
        contentContainerStyle={[styles.scrollContent, { paddingBottom: bottomPadding }]}
        showsVerticalScrollIndicator={false}
        refreshControl={
          <RefreshControl
            refreshing={refreshing}
            onRefresh={() => {
              void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Light);
              void refreshAll();
            }}
            tintColor={palette.accent}
          />
        }
      >
        {/* Native Large Title Header */}
        <View style={styles.header}>
          <View style={styles.headerLeft}>
            <Text style={[styles.largeTitle, { color: palette.ink }]}>OpenSUI 水</Text>
            <Text style={[styles.subtitle, { color: palette.ink2 }]}>
              {workingAgents.length} droplet{workingAgents.length === 1 ? '' : 's'} active right now
            </Text>
          </View>
          <View style={styles.headerActions}>
            <Pressable
              onPress={() => {
                void Haptics.selectionAsync();
                router.navigate('/(tabs)/connect');
              }}
              style={({ pressed }) => [
                styles.modePill,
                {
                  backgroundColor:
                    connection.mode === 'live' ? palette.goodSoft : palette.accentSoft,
                  borderColor: palette.border,
                  opacity: pressed ? 0.75 : 1,
                },
              ]}
            >
              <View
                style={[
                  styles.modeDot,
                  {
                    backgroundColor:
                      connection.mode === 'live' ? palette.good : palette.accent,
                  },
                ]}
              />
              <Text
                style={[
                  styles.modePillText,
                  {
                    color: connection.mode === 'live' ? palette.good : palette.accent,
                  },
                ]}
              >
                {connection.mode === 'live' ? 'Live' : 'Demo'}
              </Text>
            </Pressable>

            <Pressable
              onPress={toggleTheme}
              accessibilityLabel={`Switch theme (${palette.label})`}
              style={({ pressed }) => [
                styles.themeButton,
                {
                  backgroundColor: palette.surface,
                  borderColor: palette.borderStrong,
                  opacity: pressed ? 0.72 : 1,
                },
              ]}
            >
              <Ionicons
                name={
                  themeMode === 'onsen'
                    ? 'moon'
                    : themeMode === 'clean'
                      ? 'document-outline'
                      : 'sunny-outline'
                }
                size={16}
                color={themeMode === 'onsen' ? palette.accent : palette.ink2}
              />
            </Pressable>
          </View>
        </View>

        {/* Live 3D Sui Companion Hero Stage (1:1 Web UI .card + .stage-studio) */}
        {heroAgent && (
          <View
            style={[
              styles.heroCard,
              cardShadow,
              {
                backgroundColor: palette.surface,
                borderColor: palette.border,
              },
            ]}
          >
            <View style={styles.heroTopRow}>
              <View
                style={[
                  styles.heroStageWrap,
                  {
                    backgroundColor: palette.stageStudio,
                    borderColor: palette.border,
                  },
                ]}
              >
                <SuiDroplet3D
                  droplet={heroAgent.droplet}
                  status={heroAgent.status}
                  size={140}
                  interactive
                  orbitColors={
                    (activeWorkerCountByAgent[heroAgent.id] ?? 0) > 0
                      ? ORBIT_PALETTE.slice(0, Math.min(activeWorkerCountByAgent[heroAgent.id] ?? 0, 3))
                      : []
                  }
                />
              </View>
              <View style={styles.heroInfo}>
                <View style={styles.heroTitleRow}>
                  <Text style={[styles.heroName, { color: palette.ink }]} numberOfLines={1}>
                    {heroAgent.name}
                  </Text>
                  <View
                    style={[
                      styles.heroBadge,
                      { backgroundColor: getStatusMeta(heroAgent.status, palette).bg },
                    ]}
                  >
                    <View
                      style={[
                        styles.heroBadgeDot,
                        { backgroundColor: getStatusMeta(heroAgent.status, palette).dot },
                      ]}
                    />
                    <Text
                      style={[
                        styles.heroBadgeText,
                        { color: getStatusMeta(heroAgent.status, palette).color },
                      ]}
                    >
                      {getStatusMeta(heroAgent.status, palette).label}
                    </Text>
                  </View>
                </View>
                <Text style={[styles.heroRole, { color: palette.ink2 }]} numberOfLines={1}>
                  {heroAgent.roleTitle} · {heroAgent.droplet.material.replace('_', ' ')}
                </Text>
                <Text style={[styles.heroHint, { color: palette.ink3 }]}>
                  Drag to spin 360° · Tap to poke
                </Text>
                <View style={styles.heroButtons}>
                  <Pressable
                    onPress={() => {
                      void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Light);
                      setStudioAgentId(heroAgent.id);
                    }}
                    style={({ pressed }) => [
                      styles.heroBtnPrimary,
                      {
                        backgroundColor: palette.surface,
                        borderColor: palette.borderStrong,
                        opacity: pressed ? 0.78 : 1,
                      },
                    ]}
                  >
                    <Ionicons name="sparkles-outline" size={14} color={palette.ink2} />
                    <Text style={[styles.heroBtnPrimaryText, { color: palette.ink }]}>
                      3D Studio
                    </Text>
                  </Pressable>
                  <Pressable
                    onPress={() => openAgentChat(heroAgent)}
                    style={({ pressed }) => [
                      styles.heroBtnSolid,
                      {
                        backgroundColor: palette.primary,
                        opacity: pressed ? 0.85 : 1,
                      },
                    ]}
                  >
                    <Ionicons name="chatbubble-ellipses-outline" size={14} color={palette.onPrimary} />
                    <Text style={[styles.heroBtnSolidText, { color: palette.onPrimary }]}>
                      Chat
                    </Text>
                  </Pressable>
                </View>
              </View>
            </View>
            <ScrollView
              horizontal
              showsHorizontalScrollIndicator={false}
              contentContainerStyle={styles.heroSwitcherRow}
            >
              {agents.map((agent) => {
                const selected = agent.id === heroAgent.id;
                return (
                  <Pressable
                    key={agent.id}
                    onPress={() => {
                      void Haptics.selectionAsync();
                      setHeroAgentId(agent.id);
                    }}
                    style={({ pressed }) => [
                      styles.heroSwitchPill,
                      {
                        backgroundColor: selected ? palette.accentSoft : palette.surfaceSunken,
                        borderColor: selected ? palette.accentLine : palette.border,
                        opacity: pressed ? 0.75 : 1,
                      },
                    ]}
                  >
                    <View
                      style={[
                        styles.heroSwitchDot,
                        { backgroundColor: agent.droplet.primaryColor },
                      ]}
                    />
                    <Text
                      style={[
                        styles.heroSwitchText,
                        { color: selected ? palette.accent : palette.ink2 },
                      ]}
                    >
                      {agent.name}
                    </Text>
                  </Pressable>
                );
              })}
            </ScrollView>
          </View>
        )}

        {/* Urgent Needs You Banner (1:1 Web UI .card + warn outline CTA) */}
        {pendingAttention.length > 0 && (
          <Pressable
            onPress={openAttention}
            style={({ pressed }) => [
              styles.needsYouBanner,
              cardShadow,
              {
                backgroundColor: palette.surface,
                borderColor: withAlpha(palette.warnDot, 0.34),
                transform: [{ scale: pressed ? 0.99 : 1 }],
              },
            ]}
          >
            <View style={[styles.needsYouIconWrap, { backgroundColor: palette.warnSoft }]}>
              <Ionicons name="notifications-outline" size={18} color={palette.warn} />
            </View>
            <View style={styles.needsYouCopy}>
              <Text style={[styles.needsYouTitle, { color: palette.ink }]}>
                {pendingAttention.length} item{pendingAttention.length === 1 ? '' : 's'} need
                {pendingAttention.length === 1 ? 's' : ''} you
              </Text>
              <Text style={[styles.needsYouSubtitle, { color: palette.ink2 }]} numberOfLines={1}>
                {pendingAttention[0]?.title}
              </Text>
            </View>
            <View
              style={[
                styles.needsYouCta,
                {
                  backgroundColor: palette.warnSoft,
                  borderColor: withAlpha(palette.warnDot, 0.38),
                },
              ]}
            >
              <Text style={[styles.needsYouCtaText, { color: palette.warn }]}>Review</Text>
              <Ionicons name="chevron-forward" size={13} color={palette.warn} />
            </View>
          </Pressable>
        )}

        {/* Working now strip */}
        {workingAgents.length > 0 && (
          <View style={styles.section}>
            <View style={styles.sectionHeader}>
              <View style={styles.sectionTitleRow}>
                <Text style={[styles.sectionTitle, { color: palette.ink2 }]}>Working now</Text>
              </View>
              <Text style={[styles.sectionHint, { color: palette.ink3 }]}>Tap to jump in</Text>
            </View>
            <ScrollView
              horizontal
              showsHorizontalScrollIndicator={false}
              contentContainerStyle={styles.workingStrip}
            >
              {workingAgents.map((agent) => {
                const statusMeta = getStatusMeta(agent.status, palette);
                const activeWorkers = activeWorkerCountByAgent[agent.id] ?? 0;
                const orbitColors =
                  activeWorkers > 0
                    ? ORBIT_PALETTE.slice(0, Math.min(activeWorkers, 3))
                    : [agent.droplet.coreColor];
                return (
                  <Pressable
                    key={agent.id}
                    onPress={() => openAgentChat(agent)}
                    style={({ pressed }) => [
                      styles.workingCard,
                      cardShadow,
                      {
                        backgroundColor: palette.surface,
                        borderColor: palette.border,
                        transform: [{ scale: pressed ? 0.97 : 1 }],
                      },
                    ]}
                  >
                    <SuiDropletAvatar
                      droplet={agent.droplet}
                      status={agent.status}
                      size={50}
                      orbitColors={orbitColors}
                    />
                    <Text style={[styles.workingName, { color: palette.ink }]} numberOfLines={1}>
                      {agent.name}
                    </Text>
                    <View style={[styles.workingStatusPill, { backgroundColor: statusMeta.bg }]}>
                      <Text style={[styles.workingStatusText, { color: statusMeta.color }]}>
                        {statusMeta.label}
                      </Text>
                    </View>
                    {activeWorkers > 0 && (
                      <Text style={[styles.workerMiniLabel, { color: palette.ink3 }]}>
                        {activeWorkers} subagent{activeWorkers === 1 ? '' : 's'}
                      </Text>
                    )}
                  </Pressable>
                );
              })}
            </ScrollView>
          </View>
        )}

        {/* Pinned teammates */}
        {pinnedAgents.length > 0 && (
          <View style={styles.section}>
            <View style={styles.sectionHeader}>
              <View style={styles.sectionTitleRow}>
                <Text style={[styles.sectionTitle, { color: palette.ink2 }]}>
                  Pinned teammates
                </Text>
              </View>
              <Text style={[styles.sectionHint, { color: palette.ink3 }]}>
                {pinnedAgents.length}
              </Text>
            </View>
            <View
              style={[
                styles.groupedCard,
                cardShadow,
                {
                  backgroundColor: palette.surface,
                  borderColor: palette.border,
                },
              ]}
            >
              {pinnedAgents.map((agent, idx) =>
                renderAgentRow(agent, idx === pinnedAgents.length - 1),
              )}
            </View>
          </View>
        )}

        {/* Team droplets */}
        {teamAgents.length > 0 && (
          <View style={styles.section}>
            <View style={styles.sectionHeader}>
              <View style={styles.sectionTitleRow}>
                <Text style={[styles.sectionTitle, { color: palette.ink2 }]}>Team droplets</Text>
              </View>
              <Text style={[styles.sectionHint, { color: palette.ink3 }]}>
                {teamAgents.length}
              </Text>
            </View>
            <View
              style={[
                styles.groupedCard,
                cardShadow,
                {
                  backgroundColor: palette.surface,
                  borderColor: palette.border,
                },
              ]}
            >
              {teamAgents.map((agent, idx) =>
                renderAgentRow(agent, idx === teamAgents.length - 1),
              )}
            </View>
          </View>
        )}
      </ScrollView>
      <DropletStudioModal
        visible={studioAgent !== null}
        agent={studioAgent}
        onClose={() => setStudioAgentId(null)}
        onSave={(agentId, droplet) => {
          updateAgentDroplet(agentId, droplet);
          setStudioAgentId(null);
        }}
      />
    </SafeAreaView>
  );
}

const styles = StyleSheet.create({
  safe: {
    flex: 1,
  },
  ambientBlobTop: {
    position: 'absolute',
    top: -70,
    left: -50,
    width: 240,
    height: 240,
    borderRadius: 120,
  },
  ambientBlobRight: {
    position: 'absolute',
    top: 120,
    right: -80,
    width: 210,
    height: 210,
    borderRadius: 105,
  },
  scrollContent: {
    paddingHorizontal: 16,
    paddingTop: 8,
    gap: 18,
  },
  header: {
    flexDirection: 'row',
    alignItems: 'flex-start',
    justifyContent: 'space-between',
    paddingTop: 6,
    gap: 12,
  },
  headerLeft: {
    flex: 1,
  },
  largeTitle: {
    fontSize: 24,
    fontWeight: '700',
    letterSpacing: -0.5,
  },
  subtitle: {
    fontSize: 13,
    fontWeight: '400',
    marginTop: 2,
  },
  headerActions: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    paddingTop: 2,
  },
  heroCard: {
    borderRadius: RADII.card,
    borderWidth: 1,
    padding: 14,
    gap: 12,
  },
  heroTopRow: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 12,
  },
  heroStageWrap: {
    width: 140,
    height: 140,
    borderRadius: RADII.inset,
    borderWidth: 1,
    alignItems: 'center',
    justifyContent: 'center',
    overflow: 'hidden',
  },
  heroInfo: {
    flex: 1,
    gap: 5,
  },
  heroTitleRow: {
    flexDirection: 'row',
    alignItems: 'center',
    flexWrap: 'wrap',
    gap: 6,
  },
  heroName: {
    fontSize: 18,
    fontWeight: '700',
    letterSpacing: -0.3,
  },
  heroBadge: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 4,
    paddingHorizontal: 7,
    paddingVertical: 2,
    borderRadius: RADII.chip,
  },
  heroBadgeDot: {
    width: 6,
    height: 6,
    borderRadius: 3,
  },
  heroBadgeText: {
    fontSize: 11,
    fontWeight: '600',
  },
  heroRole: {
    fontSize: 12.5,
    fontWeight: '500',
  },
  heroHint: {
    fontSize: 11.5,
    fontWeight: '400',
  },
  heroButtons: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    marginTop: 4,
  },
  heroBtnPrimary: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 5,
    paddingHorizontal: 11,
    paddingVertical: 7,
    borderRadius: RADII.control,
    borderWidth: 1,
  },
  heroBtnPrimaryText: {
    fontSize: 12.5,
    fontWeight: '500',
  },
  heroBtnSolid: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 5,
    paddingHorizontal: 12,
    paddingVertical: 7,
    borderRadius: RADII.control,
  },
  heroBtnSolidText: {
    fontSize: 12.5,
    fontWeight: '600',
  },
  heroSwitcherRow: {
    gap: 6,
    paddingRight: 4,
  },
  heroSwitchPill: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
    paddingHorizontal: 10,
    paddingVertical: 5,
    borderRadius: RADII.control,
    borderWidth: 1,
  },
  heroSwitchDot: {
    width: 7,
    height: 7,
    borderRadius: 3.5,
  },
  heroSwitchText: {
    fontSize: 12,
    fontWeight: '500',
  },
  modePill: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
    paddingHorizontal: 10,
    paddingVertical: 6,
    borderRadius: RADII.control,
    borderWidth: 1,
  },
  modeDot: {
    width: 7,
    height: 7,
    borderRadius: 3.5,
  },
  modePillText: {
    fontSize: 12,
    fontWeight: '600',
  },
  themeButton: {
    width: 34,
    height: 34,
    borderRadius: RADII.control,
    alignItems: 'center',
    justifyContent: 'center',
    borderWidth: 1,
  },
  needsYouBanner: {
    flexDirection: 'row',
    alignItems: 'center',
    padding: 12,
    borderRadius: RADII.card,
    borderWidth: 1,
    gap: 11,
  },
  needsYouIconWrap: {
    width: 34,
    height: 34,
    borderRadius: RADII.control,
    alignItems: 'center',
    justifyContent: 'center',
  },
  needsYouCopy: {
    flex: 1,
    gap: 2,
  },
  needsYouTitle: {
    fontSize: 14,
    fontWeight: '600',
  },
  needsYouSubtitle: {
    fontSize: 12.5,
    fontWeight: '400',
  },
  needsYouCta: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 2,
    paddingHorizontal: 10,
    paddingVertical: 6,
    borderRadius: RADII.control,
    borderWidth: 1,
  },
  needsYouCtaText: {
    fontSize: 12,
    fontWeight: '600',
  },
  section: {
    gap: 8,
  },
  sectionHeader: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
    paddingHorizontal: 2,
  },
  sectionTitleRow: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
  },
  sectionTitle: {
    fontSize: 12,
    fontWeight: '600',
    letterSpacing: 0,
  },
  sectionHint: {
    fontSize: 12,
    fontWeight: '400',
  },
  workingStrip: {
    gap: 10,
    paddingRight: 8,
  },
  workingCard: {
    width: 102,
    alignItems: 'center',
    paddingVertical: 11,
    paddingHorizontal: 8,
    borderRadius: RADII.card,
    borderWidth: 1,
    gap: 5,
  },
  workingName: {
    fontSize: 13.5,
    fontWeight: '600',
    marginTop: 2,
  },
  workingStatusPill: {
    paddingHorizontal: 7,
    paddingVertical: 2,
    borderRadius: RADII.chip,
  },
  workingStatusText: {
    fontSize: 11,
    fontWeight: '500',
  },
  workerMiniLabel: {
    fontSize: 10.5,
    fontWeight: '400',
  },
  groupedCard: {
    borderRadius: RADII.card,
    borderWidth: 1,
    overflow: 'hidden',
  },
  agentRow: {
    flexDirection: 'row',
    alignItems: 'center',
    paddingHorizontal: 14,
    paddingVertical: 12,
    gap: 12,
  },
  avatarWrap: {
    position: 'relative',
    width: 50,
    height: 50,
  },
  statusDot: {
    position: 'absolute',
    right: 2,
    bottom: 2,
    width: 10,
    height: 10,
    borderRadius: 5,
    borderWidth: 2,
  },
  agentBody: {
    flex: 1,
    gap: 3,
  },
  agentTopLine: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
    gap: 8,
  },
  nameCluster: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
    flex: 1,
  },
  agentName: {
    fontSize: 15,
    fontWeight: '600',
  },
  folderPill: {
    paddingHorizontal: 6,
    paddingVertical: 1.5,
    borderRadius: RADII.chip,
    borderWidth: StyleSheet.hairlineWidth,
    maxWidth: 118,
  },
  folderPillText: {
    fontSize: 10.5,
    fontWeight: '500',
  },
  timestamp: {
    fontSize: 11.5,
    fontWeight: '400',
  },
  roleLine: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
    gap: 8,
  },
  roleText: {
    fontSize: 12.5,
    fontWeight: '400',
    flex: 1,
  },
  statusBadge: {
    paddingHorizontal: 7,
    paddingVertical: 2,
    borderRadius: RADII.chip,
  },
  statusBadgeText: {
    fontSize: 11,
    fontWeight: '500',
  },
  previewLine: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
    gap: 8,
    marginTop: 1,
  },
  previewText: {
    fontSize: 13,
    flex: 1,
  },
  trailingMeta: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 5,
  },
  threadCountPill: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 2,
    paddingHorizontal: 6,
    paddingVertical: 2,
    borderRadius: RADII.chip,
  },
  threadCountText: {
    fontSize: 10.5,
    fontWeight: '500',
  },
  unreadBadge: {
    minWidth: 19,
    height: 19,
    paddingHorizontal: 5,
    borderRadius: RADII.chip,
    alignItems: 'center',
    justifyContent: 'center',
  },
  unreadText: {
    fontSize: 11,
    fontWeight: '600',
  },
});
