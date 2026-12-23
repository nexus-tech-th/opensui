import React, { useMemo, useState } from 'react';
import {
  KeyboardAvoidingView,
  Platform,
  Pressable,
  RefreshControl,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
} from 'react-native';
import { Ionicons } from '@expo/vector-icons';
import * as Haptics from 'expo-haptics';
import { SafeAreaView, useSafeAreaInsets } from 'react-native-safe-area-context';
import { useOpenSui } from '../../src/state/OpenSuiContext';
import { RADII, getPalette, type SuiPalette } from '../../src/theme';
import { SuiDropletAvatar } from '../../src/components/SuiDropletAvatar';
import { PrReviewSheet } from '../../src/components/PrReviewSheet';
import type { AttentionItem, AttentionKind, PrReviewGuide } from '../../src/types';

type FilterTab = 'pending' | 'resolved';

function getKindMeta(
  kind: AttentionKind,
  palette: SuiPalette,
): {
  label: string;
  icon: keyof typeof Ionicons.glyphMap;
  color: string;
  bg: string;
} {
  switch (kind) {
    case 'PR_REVIEW':
      return {
        label: 'PR Review',
        icon: 'git-pull-request-outline',
        color: palette.accent,
        bg: palette.accentSoft,
      };
    case 'COMMAND_APPROVAL':
      return {
        label: 'Command',
        icon: 'terminal-outline',
        color: palette.warn,
        bg: palette.warnSoft,
      };
    case 'DEVICE_PAIRING':
      return {
        label: 'Device Pairing',
        icon: 'shield-checkmark-outline',
        color: palette.iris,
        bg: palette.irisSoft,
      };
    case 'SECRET_REQUIRED':
      return {
        label: 'Secret Required',
        icon: 'key-outline',
        color: palette.bad,
        bg: palette.badSoft,
      };
    case 'DIFF_APPROVAL':
      return {
        label: 'Diff Approval',
        icon: 'code-slash-outline',
        color: palette.accent,
        bg: palette.accentSoft,
      };
    case 'QUESTION':
    default:
      return {
        label: 'Question',
        icon: 'help-circle-outline',
        color: palette.iris,
        bg: palette.irisSoft,
      };
  }
}

export default function AttentionScreen() {
  const insets = useSafeAreaInsets();
  const { themeMode, attention, refreshing, refreshAll, resolveAttention } = useOpenSui();
  const palette = getPalette(themeMode);

  const [filter, setFilter] = useState<FilterTab>('pending');
  const [secretInputs, setSecretInputs] = useState<Record<string, string>>({});
  const [busyId, setBusyId] = useState<string | null>(null);
  const [activeReviewItem, setActiveReviewItem] = useState<AttentionItem | null>(null);

  const pendingItems = useMemo(
    () => attention.filter((item) => !item.resolved),
    [attention],
  );
  const resolvedItems = useMemo(
    () => attention.filter((item) => item.resolved),
    [attention],
  );
  const visibleItems = filter === 'pending' ? pendingItems : resolvedItems;

  const bottomPadding = (Platform.OS === 'ios' ? 84 : 90) + insets.bottom;

  const handleDecision = async (
    item: AttentionItem,
    decision: 'approved' | 'rejected',
    secretValue?: string,
  ) => {
    if (busyId) return;
    setBusyId(item.id);
    void Haptics.notificationAsync(
      decision === 'approved'
        ? Haptics.NotificationFeedbackType.Success
        : Haptics.NotificationFeedbackType.Warning,
    );
    try {
      await resolveAttention(item.id, decision, secretValue);
      if (secretValue !== undefined) {
        setSecretInputs((prev) => {
          const next = { ...prev };
          delete next[item.id];
          return next;
        });
      }
    } finally {
      setBusyId(null);
    }
  };

  const renderCard = (item: AttentionItem) => {
    const meta = getKindMeta(item.kind, palette);
    const isBusy = busyId === item.id;
    const secretDraft = secretInputs[item.id] ?? '';

    return (
      <View
        key={item.id}
        style={[
          styles.card,
          {
            backgroundColor: palette.surface,
            borderColor: item.resolved ? palette.border : palette.borderStrong,
          },
        ]}
      >
        <View style={styles.cardTopRow}>
          <View style={[styles.kindPill, { backgroundColor: meta.bg }]}>
            <Ionicons name={meta.icon} size={13} color={meta.color} />
            <Text style={[styles.kindPillText, { color: meta.color }]}>{meta.label}</Text>
          </View>
          <View style={styles.cardMetaRight}>
            <Text style={[styles.agentTag, { color: palette.ink2 }]}>{item.agentName}</Text>
            <Text style={[styles.dotSep, { color: palette.ink3 }]}>·</Text>
            <Text style={[styles.timeText, { color: palette.ink3 }]}>{item.createdAtLabel}</Text>
          </View>
        </View>

        <Text style={[styles.cardTitle, { color: palette.ink }]}>{item.title}</Text>
        <Text style={[styles.cardSummary, { color: palette.ink2 }]}>{item.summary}</Text>

        {/* PR_REVIEW Preview */}
        {item.kind === 'PR_REVIEW' && item.prGuide && (
          <View
            style={[
              styles.prPreview,
              {
                backgroundColor: palette.surfaceSunken,
                borderColor: palette.border,
              },
            ]}
          >
            <View style={styles.prPreviewRow}>
              <Text style={[styles.prRepoText, { color: palette.ink2 }]} numberOfLines={1}>
                {item.prGuide.repo} #{item.prGuide.prNumber}
              </Text>
              <View style={styles.statRow}>
                <Text style={[styles.statAdd, { color: palette.good }]}>
                  +{item.prGuide.additions}
                </Text>
                <Text style={[styles.statDel, { color: palette.bad }]}>
                  -{item.prGuide.deletions}
                </Text>
              </View>
            </View>
            <Text style={[styles.prVerifiedText, { color: palette.ink3 }]}>
              {item.prGuide.filesChanged} files · Verified by {item.prGuide.verifiedBy}
            </Text>
          </View>
        )}

        {/* COMMAND_APPROVAL Terminal Box */}
        {item.kind === 'COMMAND_APPROVAL' && item.commandPreview && (
          <View style={[styles.terminalBox, { backgroundColor: palette.terminalBg }]}>
            <View style={styles.terminalHeader}>
              <View style={[styles.termDot, { backgroundColor: '#F87171' }]} />
              <View style={[styles.termDot, { backgroundColor: '#F5B547' }]} />
              <View style={[styles.termDot, { backgroundColor: '#4CD495' }]} />
              <Text style={styles.terminalLabel}>sandbox shell preview</Text>
            </View>
            <Text style={[styles.terminalCode, { color: palette.terminalText }]}>
              {item.commandPreview}
            </Text>
          </View>
        )}

        {/* DEVICE_PAIRING Safety Code */}
        {item.kind === 'DEVICE_PAIRING' && item.sasCode && (
          <View
            style={[
              styles.sasCard,
              {
                backgroundColor: palette.irisSoft,
                borderColor: palette.iris,
              },
            ]}
          >
            <Text style={[styles.sasLabel, { color: palette.iris }]}>
              SAFETY CODE (COMPARE WITH HOST)
            </Text>
            <Text style={[styles.sasCode, { color: palette.ink }]}>{item.sasCode}</Text>
          </View>
        )}

        {/* SECRET_REQUIRED Write-only Input */}
        {item.kind === 'SECRET_REQUIRED' && !item.resolved && (
          <View style={styles.secretSection}>
            <View style={styles.secretInputWrap}>
              <Ionicons name="lock-closed-outline" size={16} color={palette.ink3} />
              <TextInput
                value={secretDraft}
                onChangeText={(text) =>
                  setSecretInputs((prev) => ({ ...prev, [item.id]: text }))
                }
                placeholder="Paste secret value (write-only)"
                placeholderTextColor={palette.ink3}
                secureTextEntry
                autoCapitalize="none"
                autoCorrect={false}
                style={[styles.secretInput, { color: palette.ink }]}
              />
            </View>
            <Text style={[styles.secretHint, { color: palette.ink3 }]}>
              Sealed directly into the vault broker. Never echoed or stored in transcripts.
            </Text>
          </View>
        )}

        {/* Actions or Resolved Pill */}
        {item.resolved ? (
          <View
            style={[
              styles.resolvedBanner,
              {
                backgroundColor:
                  item.resolution === 'rejected' ? palette.badSoft : palette.goodSoft,
              },
            ]}
          >
            <Ionicons
              name={item.resolution === 'rejected' ? 'close-circle' : 'checkmark-circle'}
              size={16}
              color={item.resolution === 'rejected' ? palette.bad : palette.good}
            />
            <Text
              style={[
                styles.resolvedText,
                {
                  color: item.resolution === 'rejected' ? palette.bad : palette.good,
                },
              ]}
            >
              {item.resolution === 'submitted'
                ? 'Submitted to Vault'
                : item.resolution === 'rejected'
                  ? 'Rejected'
                  : 'Approved'}
            </Text>
          </View>
        ) : item.kind === 'SECRET_REQUIRED' ? (
          <View style={styles.actionsRow}>
            <Pressable
              disabled={isBusy}
              onPress={() => {
                void handleDecision(item, 'rejected');
              }}
              style={({ pressed }) => [
                styles.secondaryBtn,
                {
                  backgroundColor: palette.surfaceSunken,
                  borderColor: palette.border,
                  opacity: pressed || isBusy ? 0.7 : 1,
                },
              ]}
            >
              <Text style={[styles.secondaryBtnText, { color: palette.bad }]}>Dismiss</Text>
            </Pressable>
            <Pressable
              disabled={isBusy || !secretDraft.trim()}
              onPress={() => {
                void handleDecision(item, 'approved', secretDraft.trim());
              }}
              style={({ pressed }) => [
                styles.primaryBtn,
                {
                  backgroundColor: secretDraft.trim() ? palette.accent : palette.surfaceSunken,
                  opacity: pressed || isBusy ? 0.75 : 1,
                },
              ]}
            >
              <Ionicons
                name="shield-checkmark"
                size={15}
                color={secretDraft.trim() ? palette.accentText : palette.ink3}
              />
              <Text
                style={[
                  styles.primaryBtnText,
                  { color: secretDraft.trim() ? palette.accentText : palette.ink3 },
                ]}
              >
                Submit to Vault
              </Text>
            </Pressable>
          </View>
        ) : (
          <View style={styles.actionsStack}>
            {item.prGuide && (
              <Pressable
                onPress={() => {
                  void Haptics.selectionAsync();
                  setActiveReviewItem(item);
                }}
                style={({ pressed }) => [
                  styles.guideBtn,
                  {
                    backgroundColor: palette.accentSoft,
                    borderColor: palette.border,
                    opacity: pressed ? 0.75 : 1,
                  },
                ]}
              >
                <Ionicons name="document-text-outline" size={15} color={palette.accent} />
                <Text style={[styles.guideBtnText, { color: palette.accent }]}>
                  Open 60s PR Review Guide
                </Text>
              </Pressable>
            )}
            <View style={styles.actionsRow}>
              <Pressable
                disabled={isBusy}
                onPress={() => {
                  void handleDecision(item, 'rejected');
                }}
                style={({ pressed }) => [
                  styles.secondaryBtn,
                  {
                    backgroundColor: palette.badSoft,
                    borderColor: 'transparent',
                    opacity: pressed || isBusy ? 0.72 : 1,
                  },
                ]}
              >
                <Ionicons name="close" size={16} color={palette.bad} />
                <Text style={[styles.secondaryBtnText, { color: palette.bad }]}>Reject</Text>
              </Pressable>
              <Pressable
                disabled={isBusy}
                onPress={() => {
                  void handleDecision(item, 'approved');
                }}
                style={({ pressed }) => [
                  styles.primaryBtn,
                  {
                    backgroundColor: palette.good,
                    opacity: pressed || isBusy ? 0.78 : 1,
                  },
                ]}
              >
                <Ionicons name="checkmark" size={16} color="#FFFFFF" />
                <Text style={[styles.primaryBtnText, { color: '#FFFFFF' }]}>
                  {item.kind === 'DEVICE_PAIRING' ? 'Approve Pairing' : 'Approve'}
                </Text>
              </Pressable>
            </View>
          </View>
        )}
      </View>
    );
  };

  const activeGuide: PrReviewGuide | null = activeReviewItem?.prGuide ?? null;

  return (
    <SafeAreaView
      style={[styles.safe, { backgroundColor: palette.stage }]}
      edges={['top', 'left', 'right']}
    >
      <KeyboardAvoidingView
        style={styles.flex}
        behavior={Platform.OS === 'ios' ? 'padding' : undefined}
      >
        <ScrollView
          contentContainerStyle={[styles.scrollContent, { paddingBottom: bottomPadding }]}
          showsVerticalScrollIndicator={false}
          keyboardShouldPersistTaps="handled"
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
          <View style={styles.header}>
            <View>
              <Text style={[styles.largeTitle, { color: palette.ink }]}>Needs You</Text>
              <Text style={[styles.subtitle, { color: palette.ink2 }]}>
                One-tap approvals, safety codes, and sealed secrets
              </Text>
            </View>
            {pendingItems.length > 0 && (
              <View style={[styles.countChip, { backgroundColor: palette.badSoft }]}>
                <Text style={[styles.countChipText, { color: palette.bad }]}>
                  {pendingItems.length}
                </Text>
              </View>
            )}
          </View>

          {/* Filter Pills */}
          <View style={[styles.segmentBar, { backgroundColor: palette.surfaceSunken }]}>
            {(
              [
                { key: 'pending', label: `Pending (${pendingItems.length})` },
                { key: 'resolved', label: `Resolved (${resolvedItems.length})` },
              ] as const
            ).map((tab) => {
              const selected = filter === tab.key;
              return (
                <Pressable
                  key={tab.key}
                  onPress={() => {
                    void Haptics.selectionAsync();
                    setFilter(tab.key);
                  }}
                  style={[
                    styles.segmentPill,
                    selected && {
                      backgroundColor: palette.selected,
                      borderColor: palette.border,
                      borderWidth: StyleSheet.hairlineWidth,
                      shadowColor: '#0F172A',
                      shadowOpacity: 0.08,
                      shadowRadius: 3,
                      shadowOffset: { width: 0, height: 1 },
                    },
                  ]}
                >
                  <Text
                    style={[
                      styles.segmentText,
                      {
                        color: selected ? palette.ink : palette.ink2,
                        fontWeight: selected ? '700' : '500',
                      },
                    ]}
                  >
                    {tab.label}
                  </Text>
                </Pressable>
              );
            })}
          </View>

          {visibleItems.length === 0 ? (
            <View
              style={[
                styles.emptyCard,
                {
                  backgroundColor: palette.surface,
                  borderColor: palette.border,
                },
              ]}
            >
              <SuiDropletAvatar
                droplet={{
                  primaryColor: palette.accent,
                  coreColor: '#AEE8FA',
                  material: 'aqua_glass',
                  accessory: 'leaf',
                }}
                status={filter === 'pending' ? 'IDLE' : 'PAUSED'}
                size={76}
              />
              <Text style={[styles.emptyTitle, { color: palette.ink }]}>
                {filter === 'pending' ? 'All caught up!' : 'No resolved items yet'}
              </Text>
              <Text style={[styles.emptySubtitle, { color: palette.ink2 }]}>
                {filter === 'pending'
                  ? 'Your droplets are humming along smoothly with zero blockers waiting on you.'
                  : 'Approvals, pairing confirmations, and vault submissions will appear here.'}
              </Text>
            </View>
          ) : (
            <View style={styles.cardList}>{visibleItems.map(renderCard)}</View>
          )}
        </ScrollView>
      </KeyboardAvoidingView>

      <PrReviewSheet
        visible={activeReviewItem !== null && activeGuide !== null}
        guide={activeGuide}
        onClose={() => setActiveReviewItem(null)}
        onDecision={(decision) => {
          const item = activeReviewItem;
          setActiveReviewItem(null);
          if (item) {
            void handleDecision(item, decision);
          }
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
  scrollContent: {
    paddingHorizontal: 16,
    paddingTop: 8,
    gap: 16,
  },
  header: {
    flexDirection: 'row',
    alignItems: 'flex-start',
    justifyContent: 'space-between',
    paddingTop: 6,
    gap: 12,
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
  countChip: {
    minWidth: 28,
    height: 28,
    paddingHorizontal: 8,
    borderRadius: RADII.chip,
    alignItems: 'center',
    justifyContent: 'center',
    marginTop: 2,
  },
  countChipText: {
    fontSize: 13,
    fontWeight: '700',
  },
  segmentBar: {
    flexDirection: 'row',
    padding: 3,
    borderRadius: RADII.inset,
    gap: 3,
  },
  segmentPill: {
    flex: 1,
    alignItems: 'center',
    paddingVertical: 8,
    borderRadius: 7,
  },
  segmentText: {
    fontSize: 13,
  },
  cardList: {
    gap: 12,
  },
  card: {
    borderRadius: RADII.card,
    borderWidth: 1,
    padding: 14,
    gap: 10,
    shadowColor: '#0F172A',
    shadowOpacity: 0.05,
    shadowRadius: 8,
    shadowOffset: { width: 0, height: 2 },
  },
  cardTopRow: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
    gap: 8,
  },
  kindPill: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 5,
    paddingHorizontal: 8,
    paddingVertical: 3,
    borderRadius: RADII.chip,
  },
  kindPillText: {
    fontSize: 11.5,
    fontWeight: '600',
  },
  cardMetaRight: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 5,
  },
  agentTag: {
    fontSize: 12,
    fontWeight: '600',
  },
  dotSep: {
    fontSize: 12,
  },
  timeText: {
    fontSize: 11.5,
    fontWeight: '400',
  },
  cardTitle: {
    fontSize: 15.5,
    fontWeight: '600',
    lineHeight: 21,
  },
  cardSummary: {
    fontSize: 13.5,
    lineHeight: 19,
  },
  prPreview: {
    borderRadius: RADII.inset,
    borderWidth: 1,
    padding: 11,
    gap: 4,
  },
  prPreviewRow: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
    gap: 8,
  },
  prRepoText: {
    fontSize: 12.5,
    fontWeight: '600',
    flex: 1,
  },
  statRow: {
    flexDirection: 'row',
    gap: 6,
  },
  statAdd: {
    fontSize: 12,
    fontWeight: '600',
    fontFamily: Platform.OS === 'ios' ? 'Menlo' : 'monospace',
  },
  statDel: {
    fontSize: 12,
    fontWeight: '600',
    fontFamily: Platform.OS === 'ios' ? 'Menlo' : 'monospace',
  },
  prVerifiedText: {
    fontSize: 11.5,
    fontWeight: '400',
  },
  terminalBox: {
    borderRadius: RADII.inset,
    padding: 12,
    gap: 8,
  },
  terminalHeader: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 5,
  },
  termDot: {
    width: 8,
    height: 8,
    borderRadius: 4,
  },
  terminalLabel: {
    color: 'rgba(226, 239, 248, 0.55)',
    fontSize: 10.5,
    fontWeight: '600',
    marginLeft: 4,
    textTransform: 'uppercase',
    letterSpacing: 0.5,
  },
  terminalCode: {
    fontSize: 12.5,
    lineHeight: 18,
    fontFamily: Platform.OS === 'ios' ? 'Menlo' : 'monospace',
  },
  sasCard: {
    borderRadius: RADII.inset,
    borderWidth: 1,
    paddingVertical: 13,
    paddingHorizontal: 14,
    alignItems: 'center',
    gap: 5,
  },
  sasLabel: {
    fontSize: 11,
    fontWeight: '600',
    letterSpacing: 0.4,
  },
  sasCode: {
    fontSize: 26,
    fontWeight: '700',
    letterSpacing: 4,
    fontFamily: Platform.OS === 'ios' ? 'Menlo' : 'monospace',
  },
  secretSection: {
    gap: 6,
  },
  secretInputWrap: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    borderRadius: RADII.control,
    paddingHorizontal: 11,
    height: 40,
    backgroundColor: 'rgba(15, 23, 42, 0.06)',
  },
  secretInput: {
    flex: 1,
    fontSize: 13.5,
    fontFamily: Platform.OS === 'ios' ? 'Menlo' : 'monospace',
  },
  secretHint: {
    fontSize: 11.5,
    lineHeight: 16,
  },
  actionsStack: {
    gap: 8,
  },
  guideBtn: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'center',
    gap: 6,
    paddingVertical: 9,
    borderRadius: RADII.control,
    borderWidth: 1,
  },
  guideBtnText: {
    fontSize: 13,
    fontWeight: '500',
  },
  actionsRow: {
    flexDirection: 'row',
    gap: 8,
  },
  secondaryBtn: {
    flex: 1,
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'center',
    gap: 5,
    paddingVertical: 9,
    borderRadius: RADII.control,
    borderWidth: 1,
  },
  secondaryBtnText: {
    fontSize: 13,
    fontWeight: '500',
  },
  primaryBtn: {
    flex: 1.35,
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'center',
    gap: 5,
    paddingVertical: 9,
    borderRadius: RADII.control,
  },
  primaryBtnText: {
    fontSize: 13,
    fontWeight: '600',
  },
  resolvedBanner: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
    paddingHorizontal: 10,
    paddingVertical: 6,
    borderRadius: RADII.chip,
    alignSelf: 'flex-start',
  },
  resolvedText: {
    fontSize: 12,
    fontWeight: '600',
  },
  emptyCard: {
    borderRadius: RADII.card,
    borderWidth: 1,
    paddingVertical: 34,
    paddingHorizontal: 22,
    alignItems: 'center',
    gap: 10,
  },
  emptyTitle: {
    fontSize: 17,
    fontWeight: '700',
    marginTop: 4,
  },
  emptySubtitle: {
    fontSize: 13.5,
    lineHeight: 19,
    textAlign: 'center',
  },
});
