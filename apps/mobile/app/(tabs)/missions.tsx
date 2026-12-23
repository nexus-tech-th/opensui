import React, { useMemo } from 'react';
import {
  Platform,
  RefreshControl,
  ScrollView,
  StyleSheet,
  Text,
  View,
} from 'react-native';
import { Ionicons } from '@expo/vector-icons';
import * as Haptics from 'expo-haptics';
import { SafeAreaView, useSafeAreaInsets } from 'react-native-safe-area-context';
import { useOpenSui } from '../../src/state/OpenSuiContext';
import { RADII, getPalette, type SuiPalette } from '../../src/theme';
import type { MissionItem } from '../../src/types';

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

function getMissionStatusMeta(
  status: MissionItem['status'],
  palette: SuiPalette,
): { label: string; color: string; bg: string; icon: keyof typeof Ionicons.glyphMap } {
  switch (status) {
    case 'completed':
      return {
        label: 'Completed',
        color: palette.good,
        bg: palette.goodSoft,
        icon: 'checkmark-circle',
      };
    case 'needs_review':
      return {
        label: 'Needs Review',
        color: palette.warn,
        bg: palette.warnSoft,
        icon: 'eye-outline',
      };
    case 'running':
    default:
      return {
        label: 'Running',
        color: palette.accent,
        bg: palette.accentSoft,
        icon: 'pulse',
      };
  }
}

export default function MissionsScreen() {
  const insets = useSafeAreaInsets();
  const { themeMode, missions, refreshing, refreshAll } = useOpenSui();
  const palette = getPalette(themeMode);

  const counts = useMemo(() => {
    let running = 0;
    let review = 0;
    let completed = 0;
    for (const mission of missions) {
      if (mission.status === 'running') running += 1;
      else if (mission.status === 'needs_review') review += 1;
      else completed += 1;
    }
    return { running, review, completed };
  }, [missions]);

  const bottomPadding = (Platform.OS === 'ios' ? 84 : 90) + insets.bottom;

  return (
    <SafeAreaView
      style={[styles.safe, { backgroundColor: palette.stage }]}
      edges={['top', 'left', 'right']}
    >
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
        <View style={styles.header}>
          <Text style={[styles.largeTitle, { color: palette.ink }]}>Missions</Text>
          <Text style={[styles.subtitle, { color: palette.ink2 }]}>
            Layered DAG progress with verified checkpoints
          </Text>
        </View>

        {/* Overview KPI Row */}
        <View style={styles.kpiRow}>
          <View
            style={[
              styles.kpiCard,
              { backgroundColor: palette.surface, borderColor: palette.border },
            ]}
          >
            <Text style={[styles.kpiValue, { color: palette.accent }]}>{counts.running}</Text>
            <Text style={[styles.kpiLabel, { color: palette.ink2 }]}>Running</Text>
          </View>
          <View
            style={[
              styles.kpiCard,
              { backgroundColor: palette.surface, borderColor: palette.border },
            ]}
          >
            <Text style={[styles.kpiValue, { color: palette.warn }]}>{counts.review}</Text>
            <Text style={[styles.kpiLabel, { color: palette.ink2 }]}>Review</Text>
          </View>
          <View
            style={[
              styles.kpiCard,
              { backgroundColor: palette.surface, borderColor: palette.border },
            ]}
          >
            <Text style={[styles.kpiValue, { color: palette.good }]}>{counts.completed}</Text>
            <Text style={[styles.kpiLabel, { color: palette.ink2 }]}>Done</Text>
          </View>
        </View>

        {/* Mission Cards */}
        <View style={styles.cardList}>
          {missions.map((mission) => {
            const statusMeta = getMissionStatusMeta(mission.status, palette);
            const pct = Math.max(0, Math.min(100, Math.round(mission.progressPercent)));
            return (
              <View
                key={mission.id}
                style={[
                  styles.missionCard,
                  {
                    backgroundColor: palette.surface,
                    borderColor: withAlpha(mission.leadColor, 0.28),
                  },
                ]}
              >
                <View style={styles.topRow}>
                  <View
                    style={[
                      styles.kindChip,
                      { backgroundColor: withAlpha(mission.leadColor, 0.14) },
                    ]}
                  >
                    <Text style={[styles.kindChipText, { color: mission.leadColor }]}>
                      {mission.kind}
                    </Text>
                  </View>
                  <View style={[styles.statusPill, { backgroundColor: statusMeta.bg }]}>
                    <Ionicons name={statusMeta.icon} size={12} color={statusMeta.color} />
                    <Text style={[styles.statusPillText, { color: statusMeta.color }]}>
                      {statusMeta.label}
                    </Text>
                  </View>
                </View>

                <Text style={[styles.missionTitle, { color: palette.ink }]}>{mission.title}</Text>

                {/* Layer Pill & Lead Droplet */}
                <View style={styles.metaRow}>
                  <View style={[styles.layerPill, { backgroundColor: palette.surfaceSunken }]}>
                    <Ionicons name="layers-outline" size={12} color={palette.ink2} />
                    <Text style={[styles.layerText, { color: palette.ink2 }]} numberOfLines={1}>
                      {mission.activeLayer}
                    </Text>
                  </View>
                  <View
                    style={[
                      styles.leadBadge,
                      { backgroundColor: withAlpha(mission.leadColor, 0.12) },
                    ]}
                  >
                    <View style={[styles.leadDot, { backgroundColor: mission.leadColor }]} />
                    <Text style={[styles.leadText, { color: palette.ink }]}>
                      {mission.leadAgentName}
                    </Text>
                  </View>
                </View>

                {/* Progress Bar */}
                <View style={styles.progressSection}>
                  <View style={styles.progressLabelRow}>
                    <Text style={[styles.stepCount, { color: palette.ink }]}>
                      {mission.completedSteps}/{mission.totalSteps} steps
                    </Text>
                    <Text style={[styles.percentText, { color: mission.leadColor }]}>
                      {pct}%
                    </Text>
                  </View>
                  <View style={[styles.track, { backgroundColor: palette.surfaceSunken }]}>
                    <View
                      style={[
                        styles.fill,
                        {
                          width: `${pct}%`,
                          backgroundColor: mission.leadColor,
                        },
                      ]}
                    />
                  </View>
                </View>

                {/* Verification Evidence Footer */}
                <View
                  style={[
                    styles.verifyFooter,
                    {
                      backgroundColor: palette.surfaceSunken,
                      borderColor: palette.border,
                    },
                  ]}
                >
                  <Ionicons
                    name={mission.status === 'completed' ? 'shield-checkmark' : 'checkmark-done-outline'}
                    size={15}
                    color={mission.status === 'completed' ? palette.good : palette.accent}
                  />
                  <Text style={[styles.verifyText, { color: palette.ink2 }]}>
                    {mission.verificationSummary}
                  </Text>
                </View>
              </View>
            );
          })}
        </View>
      </ScrollView>
    </SafeAreaView>
  );
}

const styles = StyleSheet.create({
  safe: {
    flex: 1,
  },
  scrollContent: {
    paddingHorizontal: 16,
    paddingTop: 8,
    gap: 16,
  },
  header: {
    paddingTop: 6,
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
  kpiRow: {
    flexDirection: 'row',
    gap: 10,
  },
  kpiCard: {
    flex: 1,
    borderRadius: RADII.inset,
    borderWidth: 1,
    paddingVertical: 11,
    alignItems: 'center',
    gap: 2,
  },
  kpiValue: {
    fontSize: 20,
    fontWeight: '700',
  },
  kpiLabel: {
    fontSize: 11.5,
    fontWeight: '500',
  },
  cardList: {
    gap: 12,
  },
  missionCard: {
    borderRadius: RADII.card,
    borderWidth: 1,
    padding: 15,
    gap: 11,
    shadowColor: '#0F172A',
    shadowOpacity: 0.05,
    shadowRadius: 8,
    shadowOffset: { width: 0, height: 2 },
  },
  topRow: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
    gap: 8,
  },
  kindChip: {
    paddingHorizontal: 7,
    paddingVertical: 2.5,
    borderRadius: RADII.chip,
  },
  kindChipText: {
    fontSize: 11,
    fontWeight: '600',
    letterSpacing: 0.1,
  },
  statusPill: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 4,
    paddingHorizontal: 7,
    paddingVertical: 2.5,
    borderRadius: RADII.chip,
  },
  statusPillText: {
    fontSize: 11,
    fontWeight: '600',
  },
  missionTitle: {
    fontSize: 16,
    fontWeight: '600',
    lineHeight: 21,
  },
  metaRow: {
    flexDirection: 'row',
    alignItems: 'center',
    flexWrap: 'wrap',
    gap: 8,
  },
  layerPill: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 5,
    paddingHorizontal: 8,
    paddingVertical: 4,
    borderRadius: RADII.chip,
    flexShrink: 1,
  },
  layerText: {
    fontSize: 12,
    fontWeight: '500',
  },
  leadBadge: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
    paddingHorizontal: 8,
    paddingVertical: 4,
    borderRadius: RADII.chip,
  },
  leadDot: {
    width: 7,
    height: 7,
    borderRadius: 3.5,
  },
  leadText: {
    fontSize: 12,
    fontWeight: '600',
  },
  progressSection: {
    gap: 6,
  },
  progressLabelRow: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
  },
  stepCount: {
    fontSize: 12.5,
    fontWeight: '600',
  },
  percentText: {
    fontSize: 13,
    fontWeight: '700',
  },
  track: {
    height: 8,
    borderRadius: 4,
    overflow: 'hidden',
  },
  fill: {
    height: '100%',
    borderRadius: 4,
  },
  verifyFooter: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    paddingHorizontal: 10,
    paddingVertical: 8,
    borderRadius: RADII.inset,
    borderWidth: 1,
  },
  verifyText: {
    flex: 1,
    fontSize: 12,
    lineHeight: 17,
    fontWeight: '400',
  },
});
