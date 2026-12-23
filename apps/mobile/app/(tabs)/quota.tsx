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
import { RADII, getPalette } from '../../src/theme';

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

export default function QuotaScreen() {
  const insets = useSafeAreaInsets();
  const { themeMode, quotas, refreshing, refreshAll } = useOpenSui();
  const palette = getPalette(themeMode);

  const summary = useMemo(() => {
    const totalUsd = quotas.reduce((sum, q) => sum + q.todayCostUsd, 0);
    const avgUsed =
      quotas.length > 0
        ? Math.round(quotas.reduce((sum, q) => sum + q.usedPercent, 0) / quotas.length)
        : 0;
    const reserveTriggered = quotas.filter(
      (q) => q.usedPercent >= 100 - q.humanReservePercent,
    ).length;
    return { totalUsd, avgUsed, reserveTriggered };
  }, [quotas]);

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
          <Text style={[styles.largeTitle, { color: palette.ink }]}>Quota</Text>
          <Text style={[styles.subtitle, { color: palette.ink2 }]}>
            Live provider budgets with 20% human reserve guard
          </Text>
        </View>

        {/* Total Today Spend Summary Card */}
        <View
          style={[
            styles.heroCard,
            {
              backgroundColor: palette.surface,
              borderColor: palette.border,
            },
          ]}
        >
          <View style={styles.heroTop}>
            <View style={styles.heroCopy}>
              <Text style={[styles.heroLabel, { color: palette.ink3 }]}>
                TOTAL TODAY SPEND
              </Text>
              <Text style={[styles.heroValue, { color: palette.ink }]}>
                ${summary.totalUsd.toFixed(2)}
              </Text>
            </View>
            <View style={[styles.heroIconWrap, { backgroundColor: palette.accentSoft }]}>
              <Ionicons name="cash-outline" size={24} color={palette.accent} />
            </View>
          </View>

          <View style={styles.heroStats}>
            <View style={[styles.heroPill, { backgroundColor: palette.surfaceSunken }]}>
              <Ionicons name="hardware-chip-outline" size={13} color={palette.ink2} />
              <Text style={[styles.heroPillText, { color: palette.ink2 }]}>
                {quotas.length} providers
              </Text>
            </View>
            <View style={[styles.heroPill, { backgroundColor: palette.surfaceSunken }]}>
              <Ionicons name="speedometer-outline" size={13} color={palette.ink2} />
              <Text style={[styles.heroPillText, { color: palette.ink2 }]}>
                {summary.avgUsed}% avg used
              </Text>
            </View>
            <View
              style={[
                styles.heroPill,
                {
                  backgroundColor:
                    summary.reserveTriggered > 0 ? palette.warnSoft : palette.goodSoft,
                },
              ]}
            >
              <Ionicons
                name={summary.reserveTriggered > 0 ? 'alert-circle' : 'shield-checkmark'}
                size={13}
                color={summary.reserveTriggered > 0 ? palette.warn : palette.good}
              />
              <Text
                style={[
                  styles.heroPillText,
                  {
                    color: summary.reserveTriggered > 0 ? palette.warn : palette.good,
                  },
                ]}
              >
                {summary.reserveTriggered > 0
                  ? `${summary.reserveTriggered} guarded`
                  : 'All healthy'}
              </Text>
            </View>
          </View>
        </View>

        {/* Visual 20% Interactive Human Reserve Callout */}
        <View
          style={[
            styles.reserveCard,
            {
              backgroundColor: palette.goodSoft,
              borderColor: withAlpha(palette.good, 0.3),
            },
          ]}
        >
          <View style={styles.reserveHeader}>
            <View style={[styles.reserveIcon, { backgroundColor: palette.good }]}>
              <Ionicons name="shield-checkmark" size={16} color="#FFFFFF" />
            </View>
            <View style={styles.reserveCopy}>
              <Text style={[styles.reserveTitle, { color: palette.ink }]}>
                20% Interactive Human Reserve
              </Text>
              <Text style={[styles.reserveSub, { color: palette.ink2 }]}>
                Autonomous swarms pause at 80% so you always have instant capacity for steering
                and urgent reviews.
              </Text>
            </View>
          </View>

          <View style={styles.reserveBarWrap}>
            <View style={[styles.reserveAutonomy, { backgroundColor: palette.accent }]}>
              <Text style={styles.reserveBarLabel}>80% Autonomy Pool</Text>
            </View>
            <View style={[styles.reserveHuman, { backgroundColor: palette.good }]}>
              <Text style={styles.reserveBarLabel}>20%</Text>
            </View>
          </View>
        </View>

        {/* Per-Provider Quota Cards */}
        <View style={styles.providerList}>
          {quotas.map((quota) => {
            const threshold = Math.max(0, Math.min(100, 100 - quota.humanReservePercent));
            const used = Math.max(0, Math.min(100, Math.round(quota.usedPercent)));
            const remaining = Math.max(0, 100 - used);
            const inReserve = used >= threshold;
            const barColor = inReserve ? palette.warn : quota.color;

            return (
              <View
                key={quota.id}
                style={[
                  styles.providerCard,
                  {
                    backgroundColor: palette.surface,
                    borderColor: inReserve
                      ? withAlpha(palette.warn, 0.45)
                      : withAlpha(quota.color, 0.28),
                  },
                ]}
              >
                <View style={styles.providerTop}>
                  <View style={styles.providerIdentity}>
                    <View
                      style={[
                        styles.providerDot,
                        { backgroundColor: withAlpha(quota.color, 0.16) },
                      ]}
                    >
                      <View style={[styles.providerDotInner, { backgroundColor: quota.color }]} />
                    </View>
                    <View>
                      <Text style={[styles.providerName, { color: palette.ink }]}>
                        {quota.provider}
                      </Text>
                      <Text style={[styles.accountLabel, { color: palette.ink3 }]}>
                        {quota.accountLabel}
                      </Text>
                    </View>
                  </View>

                  <View style={styles.costWrap}>
                    <Text style={[styles.costValue, { color: palette.ink }]}>
                      ${quota.todayCostUsd.toFixed(2)}
                    </Text>
                    <Text style={[styles.costLabel, { color: palette.ink3 }]}>today</Text>
                  </View>
                </View>

                {/* Progress Bar with 80% / 20% Reserve Threshold Marker */}
                <View style={styles.barSection}>
                  <View style={styles.barLabels}>
                    <Text style={[styles.usedLabel, { color: barColor }]}>
                      {used}% used
                    </Text>
                    <Text style={[styles.remLabel, { color: palette.ink2 }]}>
                      {remaining}% left
                      {inReserve ? ' · Reserve active' : ''}
                    </Text>
                  </View>

                  <View style={[styles.track, { backgroundColor: palette.surfaceSunken }]}>
                    {/* Softly tinted human reserve zone */}
                    <View
                      style={[
                        styles.reserveZone,
                        {
                          left: `${threshold}%`,
                          width: `${quota.humanReservePercent}%`,
                          backgroundColor: withAlpha(palette.good, 0.18),
                        },
                      ]}
                    />
                    <View
                      style={[
                        styles.fill,
                        {
                          width: `${used}%`,
                          backgroundColor: barColor,
                        },
                      ]}
                    />
                    {/* Crisp threshold divider line */}
                    <View
                      style={[
                        styles.thresholdLine,
                        {
                          left: `${threshold}%`,
                          backgroundColor: palette.ink,
                        },
                      ]}
                    />
                  </View>

                  <View style={styles.thresholdCaptionRow}>
                    <Text style={[styles.thresholdCaption, { color: palette.ink3 }]}>
                      0%
                    </Text>
                    <Text style={[styles.thresholdCaption, { color: palette.good }]}>
                      {threshold}% guard ({quota.humanReservePercent}% human reserve)
                    </Text>
                    <Text style={[styles.thresholdCaption, { color: palette.ink3 }]}>
                      100%
                    </Text>
                  </View>
                </View>

                <View style={styles.metaRow}>
                  <View style={[styles.metaChip, { backgroundColor: palette.surfaceSunken }]}>
                    <Ionicons name="time-outline" size={13} color={palette.ink3} />
                    <Text style={[styles.metaChipText, { color: palette.ink2 }]}>
                      {quota.resetLabel}
                    </Text>
                  </View>
                  <View style={[styles.metaChip, { backgroundColor: palette.surfaceSunken }]}>
                    <Ionicons name="flame-outline" size={13} color={quota.color} />
                    <Text style={[styles.metaChipText, { color: palette.ink2 }]}>
                      {quota.burnRateLabel}
                    </Text>
                  </View>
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
  heroCard: {
    borderRadius: RADII.card,
    borderWidth: 1,
    padding: 16,
    gap: 13,
    shadowColor: '#0F172A',
    shadowOpacity: 0.05,
    shadowRadius: 8,
    shadowOffset: { width: 0, height: 2 },
  },
  heroTop: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
  },
  heroCopy: {
    gap: 2,
  },
  heroLabel: {
    fontSize: 12,
    fontWeight: '600',
    letterSpacing: 0,
  },
  heroValue: {
    fontSize: 32,
    fontWeight: '700',
    letterSpacing: -0.8,
  },
  heroIconWrap: {
    width: 42,
    height: 42,
    borderRadius: RADII.inset,
    alignItems: 'center',
    justifyContent: 'center',
  },
  heroStats: {
    flexDirection: 'row',
    flexWrap: 'wrap',
    gap: 8,
  },
  heroPill: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 5,
    paddingHorizontal: 8,
    paddingVertical: 4,
    borderRadius: RADII.chip,
  },
  heroPillText: {
    fontSize: 11.5,
    fontWeight: '500',
  },
  reserveCard: {
    borderRadius: RADII.card,
    borderWidth: 1,
    padding: 14,
    gap: 11,
  },
  reserveHeader: {
    flexDirection: 'row',
    alignItems: 'flex-start',
    gap: 10,
  },
  reserveIcon: {
    width: 30,
    height: 30,
    borderRadius: RADII.control,
    alignItems: 'center',
    justifyContent: 'center',
    marginTop: 1,
  },
  reserveCopy: {
    flex: 1,
    gap: 2,
  },
  reserveTitle: {
    fontSize: 14,
    fontWeight: '600',
  },
  reserveSub: {
    fontSize: 12.5,
    lineHeight: 17.5,
  },
  reserveBarWrap: {
    flexDirection: 'row',
    height: 26,
    borderRadius: 10,
    overflow: 'hidden',
    gap: 2,
  },
  reserveAutonomy: {
    flex: 4,
    alignItems: 'center',
    justifyContent: 'center',
  },
  reserveHuman: {
    flex: 1,
    alignItems: 'center',
    justifyContent: 'center',
  },
  reserveBarLabel: {
    color: '#FFFFFF',
    fontSize: 11,
    fontWeight: '800',
  },
  providerList: {
    gap: 13,
  },
  providerCard: {
    borderRadius: RADII.card,
    borderWidth: 1,
    padding: 15,
    gap: 13,
  },
  providerTop: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
    gap: 8,
  },
  providerIdentity: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 10,
  },
  providerDot: {
    width: 32,
    height: 32,
    borderRadius: RADII.control,
    alignItems: 'center',
    justifyContent: 'center',
  },
  providerDotInner: {
    width: 12,
    height: 12,
    borderRadius: 6,
  },
  providerName: {
    fontSize: 16,
    fontWeight: '700',
  },
  accountLabel: {
    fontSize: 12,
    fontWeight: '500',
  },
  costWrap: {
    alignItems: 'flex-end',
  },
  costValue: {
    fontSize: 18,
    fontWeight: '800',
  },
  costLabel: {
    fontSize: 11,
    fontWeight: '500',
  },
  barSection: {
    gap: 6,
  },
  barLabels: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
  },
  usedLabel: {
    fontSize: 13,
    fontWeight: '800',
  },
  remLabel: {
    fontSize: 12,
    fontWeight: '600',
  },
  track: {
    position: 'relative',
    height: 14,
    borderRadius: 7,
    overflow: 'hidden',
  },
  reserveZone: {
    position: 'absolute',
    top: 0,
    bottom: 0,
  },
  fill: {
    height: '100%',
    borderRadius: 7,
  },
  thresholdLine: {
    position: 'absolute',
    top: 0,
    bottom: 0,
    width: 2,
    marginLeft: -1,
    opacity: 0.65,
  },
  thresholdCaptionRow: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
  },
  thresholdCaption: {
    fontSize: 10.5,
    fontWeight: '600',
  },
  metaRow: {
    flexDirection: 'row',
    flexWrap: 'wrap',
    gap: 8,
  },
  metaChip: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 5,
    paddingHorizontal: 8,
    paddingVertical: 4,
    borderRadius: RADII.chip,
  },
  metaChipText: {
    fontSize: 11.5,
    fontWeight: '500',
  },
});
