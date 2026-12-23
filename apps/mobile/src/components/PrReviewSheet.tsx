import React, { useMemo } from 'react';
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
import type { PrReviewGuide } from '../types';

export interface PrReviewSheetProps {
  visible: boolean;
  guide: PrReviewGuide | null;
  onClose: () => void;
  onDecision: (decision: 'approved' | 'rejected') => void;
}

const MONO_FONT = Platform.select({
  ios: 'Menlo',
  android: 'monospace',
  default: 'monospace',
});

function getRiskStyle(
  level: PrReviewGuide['riskLevel'],
  palette: SuiPalette,
): { label: string; bg: string; fg: string } {
  switch (level) {
    case 'low':
      return { label: 'Low Risk', bg: palette.goodSoft, fg: palette.good };
    case 'medium':
      return { label: 'Medium Risk', bg: palette.warnSoft, fg: palette.warn };
    case 'high':
      return { label: 'High Risk', bg: palette.badSoft, fg: palette.bad };
  }
}

export function PrReviewSheet({
  visible,
  guide,
  onClose,
  onDecision,
}: PrReviewSheetProps): React.JSX.Element {
  const { themeMode } = useOpenSui();
  const palette = getPalette(themeMode);
  const insets = useSafeAreaInsets();

  const diffPreviewLines = useMemo(() => {
    if (!guide?.unifiedDiff) return [];
    return guide.unifiedDiff.split('\n').slice(0, 60);
  }, [guide?.unifiedDiff]);

  const handleApprove = (): void => {
    void Haptics.notificationAsync(Haptics.NotificationFeedbackType.Success);
    onDecision('approved');
  };

  const handleReject = (): void => {
    void Haptics.notificationAsync(Haptics.NotificationFeedbackType.Warning);
    onDecision('rejected');
  };

  const risk = guide ? getRiskStyle(guide.riskLevel, palette) : null;

  return (
    <Modal
      visible={visible}
      animationType="slide"
      presentationStyle="pageSheet"
      onRequestClose={onClose}
    >
      <View style={[styles.root, { backgroundColor: palette.stage }]}>
        <View style={styles.grabberWrap}>
          <View style={[styles.grabber, { backgroundColor: palette.borderStrong }]} />
        </View>

        {/* Header */}
        <View style={[styles.header, { borderBottomColor: palette.border }]}>
          <View style={styles.headerLeft}>
            <View style={[styles.eyebrowPill, { backgroundColor: palette.irisSoft }]}>
              <Ionicons name="time-outline" size={12} color={palette.iris} />
              <Text style={[styles.eyebrowText, { color: palette.iris }]}>
                60-SECOND PR GUIDE
              </Text>
            </View>
            {guide && (
              <Text style={[styles.repoLine, { color: palette.ink3 }]} numberOfLines={1}>
                {guide.repo} · #{guide.prNumber}
                {guide.expectedHeadSha ? ` · ${guide.expectedHeadSha.slice(0, 7)}` : ''}
              </Text>
            )}
          </View>
          <Pressable
            onPress={onClose}
            accessibilityRole="button"
            accessibilityLabel="Close PR review sheet"
            style={({ pressed }) => [
              styles.closeButton,
              { backgroundColor: palette.surfaceSunken, opacity: pressed ? 0.7 : 1 },
            ]}
          >
            <Ionicons name="close" size={20} color={palette.ink} />
          </Pressable>
        </View>

        {!guide ? (
          <View style={styles.emptyWrap}>
            <Ionicons name="git-pull-request-outline" size={32} color={palette.ink3} />
            <Text style={[styles.emptyTitle, { color: palette.ink }]}>
              No PR guide selected
            </Text>
          </View>
        ) : (
          <>
            <ScrollView
              style={styles.body}
              contentContainerStyle={styles.bodyContent}
              showsVerticalScrollIndicator={false}
            >
              <Text style={[styles.title, { color: palette.ink }]}>{guide.title}</Text>
              <Text style={[styles.summary, { color: palette.ink2 }]}>{guide.summary}</Text>

              {/* Diff stats */}
              <View style={styles.statsRow}>
                <View style={[styles.statCard, { backgroundColor: palette.goodSoft }]}>
                  <Text style={[styles.statValue, { color: palette.good }]}>
                    +{guide.additions}
                  </Text>
                  <Text style={[styles.statLabel, { color: palette.good }]}>Added</Text>
                </View>
                <View style={[styles.statCard, { backgroundColor: palette.badSoft }]}>
                  <Text style={[styles.statValue, { color: palette.bad }]}>
                    -{guide.deletions}
                  </Text>
                  <Text style={[styles.statLabel, { color: palette.bad }]}>Removed</Text>
                </View>
                <View
                  style={[
                    styles.statCard,
                    { backgroundColor: palette.surface, borderColor: palette.border, borderWidth: 1 },
                  ]}
                >
                  <Text style={[styles.statValue, { color: palette.ink }]}>
                    {guide.filesChanged}
                  </Text>
                  <Text style={[styles.statLabel, { color: palette.ink3 }]}>Files</Text>
                </View>
              </View>

              {/* Badges */}
              <View style={styles.badgesRow}>
                <View style={[styles.badge, { backgroundColor: palette.goodSoft }]}>
                  <Ionicons name="shield-checkmark" size={14} color={palette.good} />
                  <Text style={[styles.badgeText, { color: palette.good }]}>
                    {guide.verifiedBy}
                  </Text>
                </View>
                {risk && (
                  <View style={[styles.badge, { backgroundColor: risk.bg }]}>
                    <Ionicons name="pulse-outline" size={14} color={risk.fg} />
                    <Text style={[styles.badgeText, { color: risk.fg }]}>{risk.label}</Text>
                  </View>
                )}
              </View>

              {/* Checklist */}
              <View
                style={[
                  styles.card,
                  { backgroundColor: palette.surface, borderColor: palette.border },
                ]}
              >
                <Text style={[styles.sectionEyebrow, { color: palette.ink3 }]}>
                  VERIFICATION CHECKLIST
                </Text>
                {guide.checklist.map((item, idx) => (
                  <View key={`${idx}_${item.slice(0, 16)}`} style={styles.checkRow}>
                    <Ionicons
                      name="checkmark-circle"
                      size={18}
                      color={palette.good}
                      style={styles.checkIcon}
                    />
                    <Text style={[styles.checkText, { color: palette.ink }]}>{item}</Text>
                  </View>
                ))}
              </View>

              {/* Diff preview */}
              {diffPreviewLines.length > 0 && (
                <View
                  style={[
                    styles.diffCard,
                    { backgroundColor: palette.surface, borderColor: palette.border },
                  ]}
                >
                  <View
                    style={[
                      styles.diffCardHeader,
                      {
                        backgroundColor: palette.surfaceSunken,
                        borderBottomColor: palette.border,
                      },
                    ]}
                  >
                    <Ionicons name="code-slash-outline" size={14} color={palette.ink2} />
                    <Text style={[styles.diffCardTitle, { color: palette.ink2 }]}>
                      DIFF PREVIEW
                    </Text>
                  </View>
                  <ScrollView horizontal showsHorizontalScrollIndicator>
                    <View style={styles.diffInner}>
                      {diffPreviewLines.map((line, index) => {
                        const isHeader =
                          line.startsWith('diff --git') ||
                          line.startsWith('index ') ||
                          line.startsWith('--- ') ||
                          line.startsWith('+++ ');
                        const isHunk = line.startsWith('@@');
                        const isAdd = line.startsWith('+') && !line.startsWith('+++');
                        const isDel = line.startsWith('-') && !line.startsWith('---');
                        const bg = isAdd
                          ? palette.goodSoft
                          : isDel
                            ? palette.badSoft
                            : isHunk
                              ? palette.accentSoft
                              : isHeader
                                ? palette.surfaceSunken
                                : 'transparent';
                        const fg = isAdd
                          ? palette.good
                          : isDel
                            ? palette.bad
                            : isHunk
                              ? palette.accent
                              : isHeader
                                ? palette.ink
                                : palette.ink2;
                        return (
                          <View
                            key={`${index}_${line.slice(0, 10)}`}
                            style={[styles.diffLine, { backgroundColor: bg }]}
                          >
                            <Text style={[styles.diffText, { color: fg }]}>
                              {line.length > 0 ? line : ' '}
                            </Text>
                          </View>
                        );
                      })}
                    </View>
                  </ScrollView>
                </View>
              )}
            </ScrollView>

            {/* Bottom action bar */}
            <View
              style={[
                styles.actionBar,
                {
                  backgroundColor: palette.surface,
                  borderTopColor: palette.border,
                  paddingBottom: Math.max(insets.bottom, 14),
                },
              ]}
            >
              <Pressable
                onPress={handleReject}
                accessibilityRole="button"
                accessibilityLabel="Request changes"
                style={({ pressed }) => [
                  styles.rejectButton,
                  {
                    backgroundColor: palette.badSoft,
                    borderColor: palette.bad,
                    opacity: pressed ? 0.8 : 1,
                  },
                ]}
              >
                <Ionicons name="return-up-back-outline" size={18} color={palette.bad} />
                <Text style={[styles.rejectLabel, { color: palette.bad }]}>
                  Request Changes
                </Text>
              </Pressable>

              <Pressable
                onPress={handleApprove}
                accessibilityRole="button"
                accessibilityLabel="Approve pull request"
                style={({ pressed }) => [
                  styles.approveButton,
                  {
                    backgroundColor: palette.good,
                    opacity: pressed ? 0.88 : 1,
                  },
                ]}
              >
                <Ionicons name="checkmark-circle" size={18} color="#FFFFFF" />
                <Text style={styles.approveLabel}>Approve PR</Text>
              </Pressable>
            </View>
          </>
        )}
      </View>
    </Modal>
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
  headerLeft: {
    flex: 1,
    gap: 6,
  },
  eyebrowPill: {
    alignSelf: 'flex-start',
    flexDirection: 'row',
    alignItems: 'center',
    gap: 5,
    paddingHorizontal: 8,
    paddingVertical: 3,
    borderRadius: RADII.chip,
  },
  eyebrowText: {
    fontSize: 11,
    fontWeight: '600',
    letterSpacing: 0.2,
  },
  repoLine: {
    fontSize: 12,
    fontFamily: MONO_FONT,
  },
  closeButton: {
    width: 34,
    height: 34,
    borderRadius: RADII.control,
    alignItems: 'center',
    justifyContent: 'center',
  },
  emptyWrap: {
    flex: 1,
    alignItems: 'center',
    justifyContent: 'center',
    gap: 8,
  },
  emptyTitle: {
    fontSize: 16,
    fontWeight: '700',
  },
  body: {
    flex: 1,
  },
  bodyContent: {
    paddingHorizontal: 18,
    paddingTop: 16,
    paddingBottom: 24,
    gap: 14,
  },
  title: {
    fontSize: 21,
    fontWeight: '800',
    letterSpacing: -0.4,
    lineHeight: 27,
  },
  summary: {
    fontSize: 14.5,
    lineHeight: 21,
  },
  statsRow: {
    flexDirection: 'row',
    gap: 10,
  },
  statCard: {
    flex: 1,
    borderRadius: RADII.inset,
    paddingVertical: 11,
    paddingHorizontal: 10,
    alignItems: 'center',
    gap: 2,
  },
  statValue: {
    fontSize: 17,
    fontWeight: '700',
    fontFamily: MONO_FONT,
  },
  statLabel: {
    fontSize: 11.5,
    fontWeight: '500',
  },
  badgesRow: {
    flexDirection: 'row',
    flexWrap: 'wrap',
    gap: 8,
  },
  badge: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 5,
    paddingHorizontal: 8,
    paddingVertical: 4,
    borderRadius: RADII.chip,
  },
  badgeText: {
    fontSize: 11.5,
    fontWeight: '600',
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
  checkRow: {
    flexDirection: 'row',
    alignItems: 'flex-start',
    gap: 10,
  },
  checkIcon: {
    marginTop: 1,
  },
  checkText: {
    flex: 1,
    fontSize: 13.5,
    lineHeight: 19,
    fontWeight: '400',
  },
  diffCard: {
    borderRadius: RADII.inset,
    borderWidth: 1,
    overflow: 'hidden',
  },
  diffCardHeader: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
    paddingHorizontal: 12,
    paddingVertical: 8,
    borderBottomWidth: StyleSheet.hairlineWidth,
  },
  diffCardTitle: {
    fontSize: 11,
    fontWeight: '700',
    letterSpacing: 0.6,
  },
  diffInner: {
    paddingVertical: 6,
    minWidth: '100%',
  },
  diffLine: {
    paddingHorizontal: 10,
    paddingVertical: 1.5,
  },
  diffText: {
    fontFamily: MONO_FONT,
    fontSize: 11.5,
    lineHeight: 17,
  },
  actionBar: {
    flexDirection: 'row',
    gap: 10,
    paddingHorizontal: 18,
    paddingTop: 12,
    borderTopWidth: StyleSheet.hairlineWidth,
  },
  rejectButton: {
    flex: 1,
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'center',
    gap: 6,
    paddingVertical: 14,
    borderRadius: 16,
    borderWidth: 1,
  },
  rejectLabel: {
    fontSize: 14,
    fontWeight: '700',
  },
  approveButton: {
    flex: 1.2,
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'center',
    gap: 6,
    paddingVertical: 14,
    borderRadius: 16,
  },
  approveLabel: {
    color: '#FFFFFF',
    fontSize: 14.5,
    fontWeight: '800',
  },
});
