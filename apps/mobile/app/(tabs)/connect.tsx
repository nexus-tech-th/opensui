import React, { useEffect, useState } from 'react';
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
import {
  CLEAN_PALETTE,
  DAY_PALETTE,
  ONSEN_PALETTE,
  RADII,
  getCardShadow,
  getPalette,
} from '../../src/theme';
import { SuiDropletAvatar } from '../../src/components/SuiDropletAvatar';
import { QrPairingModal } from '../../src/components/QrPairingModal';
import type { ThemeMode } from '../../src/types';

interface StatusFeedback {
  ok: boolean;
  message: string;
}

export default function ConnectScreen() {
  const insets = useSafeAreaInsets();
  const {
    themeMode,
    setThemeMode,
    connection,
    refreshing,
    refreshAll,
    connectToDaemon,
    disconnectToDemo,
    applyPairingPayload,
  } = useOpenSui();
  const palette = getPalette(themeMode);
  const cardShadow = getCardShadow(themeMode);

  const [daemonUrl, setDaemonUrl] = useState(connection.daemonUrl);
  const [bearerToken, setBearerToken] = useState('');
  const [connecting, setConnecting] = useState(false);
  const [qrVisible, setQrVisible] = useState(false);
  const [feedback, setFeedback] = useState<StatusFeedback | null>(null);

  useEffect(() => {
    if (connection.daemonUrl) {
      setDaemonUrl(connection.daemonUrl);
    }
  }, [connection.daemonUrl]);

  const bottomPadding = (Platform.OS === 'ios' ? 86 : 92) + insets.bottom;

  const handleConnect = async () => {
    if (connecting) return;
    setConnecting(true);
    setFeedback(null);
    void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Medium);
    try {
      const result = await connectToDaemon(daemonUrl.trim(), bearerToken.trim());
      setFeedback(result);
      if (result.ok) {
        setBearerToken('');
        void Haptics.notificationAsync(Haptics.NotificationFeedbackType.Success);
      } else {
        void Haptics.notificationAsync(Haptics.NotificationFeedbackType.Error);
      }
    } finally {
      setConnecting(false);
    }
  };

  const handleDisconnect = async () => {
    if (connecting) return;
    setConnecting(true);
    void Haptics.selectionAsync();
    try {
      await disconnectToDemo();
      setFeedback({ ok: true, message: 'Switched to offline Demo Mode.' });
    } finally {
      setConnecting(false);
    }
  };

  const handleQrScanned = async (rawPayload: string) => {
    setQrVisible(false);
    setConnecting(true);
    setFeedback(null);
    void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Medium);
    try {
      const result = await applyPairingPayload(rawPayload);
      setFeedback(result);
      if (result.ok) {
        void Haptics.notificationAsync(Haptics.NotificationFeedbackType.Success);
      } else {
        void Haptics.notificationAsync(Haptics.NotificationFeedbackType.Error);
      }
    } finally {
      setConnecting(false);
    }
  };

  const handleThemeSelect = (mode: ThemeMode) => {
    if (themeMode === mode) return;
    void Haptics.selectionAsync();
    setThemeMode(mode);
  };

  const healthColor =
    connection.mode === 'demo'
      ? palette.accent
      : connection.reachable
        ? palette.good
        : palette.bad;
  const healthBg =
    connection.mode === 'demo'
      ? palette.accentSoft
      : connection.reachable
        ? palette.goodSoft
        : palette.badSoft;
  const healthLabel =
    connection.mode === 'demo'
      ? 'Demo Mode'
      : connection.reachable
        ? 'Connected'
        : 'Unreachable';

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
            <Text style={[styles.largeTitle, { color: palette.ink }]}>Connect</Text>
            <Text style={[styles.subtitle, { color: palette.ink2 }]}>
              Pair your self-hosted OpenSUI daemon securely
            </Text>
          </View>

          {/* Connection Status Hero Card */}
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
              <SuiDropletAvatar
                droplet={{
                  primaryColor: healthColor,
                  coreColor: themeMode === 'onsen' ? '#7CE2FF' : '#B8EDFD',
                  material: 'aqua_glass',
                  accessory: connection.mode === 'live' ? 'none' : 'leaf',
                }}
                status={connection.mode === 'live' && connection.reachable ? 'CODING' : 'IDLE'}
                size={56}
              />
              <View style={styles.heroMeta}>
                <View style={[styles.healthBadge, { backgroundColor: healthBg }]}>
                  <View style={[styles.healthDot, { backgroundColor: healthColor }]} />
                  <Text style={[styles.healthText, { color: healthColor }]}>{healthLabel}</Text>
                </View>
                <Text style={[styles.heroEndpoint, { color: palette.ink }]} numberOfLines={1}>
                  {connection.mode === 'live'
                    ? connection.daemonUrl || 'Paired daemon'
                    : 'Local interactive sandbox'}
                </Text>
                <Text style={[styles.heroSub, { color: palette.ink3 }]}>
                  {connection.daemonVersion
                    ? `Daemon v${connection.daemonVersion}`
                    : 'No server required in Demo Mode'}
                  {connection.lastCheckedLabel ? ` · ${connection.lastCheckedLabel}` : ''}
                </Text>
              </View>
            </View>

            {connection.errorNote && (
              <View style={[styles.errorBanner, { backgroundColor: palette.badSoft }]}>
                <Ionicons name="cloud-offline-outline" size={16} color={palette.bad} />
                <Text style={[styles.errorText, { color: palette.bad }]}>
                  {connection.errorNote}
                </Text>
              </View>
            )}
          </View>

          {/* Prominent QR Pairing CTA (Web UI .cute-button primary surface) */}
          <Pressable
            onPress={() => {
              void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Light);
              setQrVisible(true);
            }}
            style={({ pressed }) => [
              styles.qrButton,
              cardShadow,
              {
                backgroundColor: palette.primary,
                transform: [{ scale: pressed ? 0.99 : 1 }],
              },
            ]}
          >
            <View
              style={[
                styles.qrIconBadge,
                {
                  backgroundColor:
                    themeMode === 'onsen'
                      ? 'rgba(6, 19, 29, 0.16)'
                      : 'rgba(255, 255, 255, 0.16)',
                },
              ]}
            >
              <Ionicons name="qr-code-outline" size={22} color={palette.onPrimary} />
            </View>
            <View style={styles.qrCopy}>
              <Text style={[styles.qrTitle, { color: palette.onPrimary }]}>
                Scan Daemon QR Code
              </Text>
              <Text
                style={[
                  styles.qrSub,
                  {
                    color:
                      themeMode === 'onsen'
                        ? 'rgba(6, 19, 29, 0.72)'
                        : 'rgba(255, 255, 255, 0.80)',
                  },
                ]}
              >
                Zero-typing pairing with opensui://pair URI
              </Text>
            </View>
            <Ionicons name="chevron-forward" size={18} color={palette.onPrimary} />
          </Pressable>

          {/* Manual Daemon URL & Token Form */}
          <View
            style={[
              styles.formCard,
              {
                backgroundColor: palette.surface,
                borderColor: palette.border,
              },
            ]}
          >
            <View style={styles.cardHeaderRow}>
              <Ionicons name="server-outline" size={16} color={palette.accent} />
              <Text style={[styles.cardHeaderTitle, { color: palette.ink }]}>
                Manual Connection
              </Text>
            </View>

            <View style={styles.fieldGroup}>
              <Text style={[styles.fieldLabel, { color: palette.ink2 }]}>Daemon URL</Text>
              <TextInput
                value={daemonUrl}
                onChangeText={setDaemonUrl}
                placeholder="http://127.0.0.1:4310 or Tailscale URL"
                placeholderTextColor={palette.ink3}
                autoCapitalize="none"
                autoCorrect={false}
                keyboardType="url"
                style={[
                  styles.textInput,
                  {
                    backgroundColor: palette.surfaceSunken,
                    borderColor: palette.border,
                    color: palette.ink,
                  },
                ]}
              />
            </View>

            <View style={styles.fieldGroup}>
              <Text style={[styles.fieldLabel, { color: palette.ink2 }]}>Bearer Token</Text>
              <TextInput
                value={bearerToken}
                onChangeText={setBearerToken}
                placeholder={
                  connection.hasToken
                    ? 'Stored securely (enter new token to replace)'
                    : 'Paste daemon bearer token'
                }
                placeholderTextColor={palette.ink3}
                secureTextEntry
                autoCapitalize="none"
                autoCorrect={false}
                style={[
                  styles.textInput,
                  {
                    backgroundColor: palette.surfaceSunken,
                    borderColor: palette.border,
                    color: palette.ink,
                  },
                ]}
              />
              <View style={styles.securityNoteRow}>
                <Ionicons name="lock-closed-outline" size={12} color={palette.good} />
                <Text style={[styles.securityNote, { color: palette.ink3 }]}>
                  Stored hardware-backed in{' '}
                  {Platform.OS === 'ios' ? 'iOS Keychain' : 'Android Keystore'}
                </Text>
              </View>
            </View>

            {feedback && (
              <View
                style={[
                  styles.feedbackBox,
                  {
                    backgroundColor: feedback.ok ? palette.goodSoft : palette.badSoft,
                  },
                ]}
              >
                <Ionicons
                  name={feedback.ok ? 'checkmark-circle' : 'alert-circle'}
                  size={16}
                  color={feedback.ok ? palette.good : palette.bad}
                />
                <Text
                  style={[
                    styles.feedbackText,
                    { color: feedback.ok ? palette.good : palette.bad },
                  ]}
                >
                  {feedback.message}
                </Text>
              </View>
            )}

            <View style={styles.formButtons}>
              <Pressable
                disabled={connecting}
                onPress={() => {
                  void handleConnect();
                }}
                style={({ pressed }) => [
                  styles.connectBtn,
                  {
                    backgroundColor: palette.primary,
                    opacity: pressed || connecting ? 0.75 : 1,
                  },
                ]}
              >
                <Ionicons name="cloud-done-outline" size={16} color={palette.onPrimary} />
                <Text style={[styles.connectBtnText, { color: palette.onPrimary }]}>
                  {connecting ? 'Connecting…' : 'Connect'}
                </Text>
              </Pressable>

              <Pressable
                disabled={connecting || connection.mode === 'demo'}
                onPress={() => {
                  void handleDisconnect();
                }}
                style={({ pressed }) => [
                  styles.demoBtn,
                  {
                    backgroundColor: palette.surface,
                    borderColor: palette.borderStrong,
                    opacity:
                      connection.mode === 'demo' ? 0.5 : pressed || connecting ? 0.72 : 1,
                  },
                ]}
              >
                <Text style={[styles.demoBtnText, { color: palette.ink }]}>Switch to Demo</Text>
              </Pressable>
            </View>
          </View>

          {/* Appearance Switcher — 1:1 Web UI themes (Pure Mist, Obsidian Aqua, Paper) */}
          <View
            style={[
              styles.formCard,
              cardShadow,
              {
                backgroundColor: palette.surface,
                borderColor: palette.border,
              },
            ]}
          >
            <View style={styles.cardHeaderRow}>
              <Ionicons name="color-palette-outline" size={16} color={palette.iris} />
              <Text style={[styles.cardHeaderTitle, { color: palette.ink }]}>Appearance</Text>
            </View>

            <View style={styles.themeRow}>
              {(
                [
                  {
                    mode: 'day' as const,
                    title: 'Pure Mist',
                    subtitle: 'Default light',
                    previewBg: DAY_PALETTE.stage,
                    previewCard: DAY_PALETTE.surface,
                    previewAccent: DAY_PALETTE.primary,
                    icon: 'sunny-outline' as const,
                  },
                  {
                    mode: 'onsen' as const,
                    title: 'Obsidian',
                    subtitle: 'Aqua dark',
                    previewBg: ONSEN_PALETTE.stage,
                    previewCard: ONSEN_PALETTE.surfaceRaised,
                    previewAccent: ONSEN_PALETTE.primary,
                    icon: 'moon-outline' as const,
                  },
                  {
                    mode: 'clean' as const,
                    title: 'Paper',
                    subtitle: 'Plain light',
                    previewBg: CLEAN_PALETTE.stage,
                    previewCard: CLEAN_PALETTE.surfaceSunken,
                    previewAccent: CLEAN_PALETTE.ink,
                    icon: 'document-outline' as const,
                  },
                ]
              ).map((option) => {
                const selected = themeMode === option.mode;
                return (
                  <Pressable
                    key={option.mode}
                    onPress={() => handleThemeSelect(option.mode)}
                    style={({ pressed }) => [
                      styles.themeOption,
                      {
                        backgroundColor: palette.surfaceSunken,
                        borderColor: selected ? palette.accent : palette.border,
                        borderWidth: selected ? 2 : StyleSheet.hairlineWidth,
                        opacity: pressed ? 0.8 : 1,
                      },
                    ]}
                  >
                    <View
                      style={[
                        styles.themePreview,
                        { backgroundColor: option.previewBg },
                      ]}
                    >
                      <View
                        style={[
                          styles.previewBubble,
                          { backgroundColor: option.previewCard },
                        ]}
                      />
                      <View
                        style={[
                          styles.previewDot,
                          { backgroundColor: option.previewAccent },
                        ]}
                      />
                    </View>
                    <View style={styles.themeOptionFooter}>
                      <View style={styles.themeTitleRow}>
                        <Ionicons
                          name={option.icon}
                          size={14}
                          color={selected ? palette.accent : palette.ink2}
                        />
                        <Text style={[styles.themeTitle, { color: palette.ink }]}>
                          {option.title}
                        </Text>
                      </View>
                      {selected && (
                        <Ionicons name="checkmark-circle" size={16} color={palette.accent} />
                      )}
                    </View>
                    <Text style={[styles.themeSubtitle, { color: palette.ink3 }]}>
                      {option.subtitle}
                    </Text>
                  </Pressable>
                );
              })}
            </View>
          </View>
        </ScrollView>
      </KeyboardAvoidingView>

      <QrPairingModal
        visible={qrVisible}
        onClose={() => setQrVisible(false)}
        onScanned={(payload) => {
          void handleQrScanned(payload);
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
    padding: 15,
    gap: 12,
  },
  heroTopRow: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 14,
  },
  heroMeta: {
    flex: 1,
    gap: 4,
  },
  healthBadge: {
    flexDirection: 'row',
    alignItems: 'center',
    alignSelf: 'flex-start',
    gap: 6,
    paddingHorizontal: 8,
    paddingVertical: 3,
    borderRadius: RADII.chip,
  },
  healthDot: {
    width: 7,
    height: 7,
    borderRadius: 3.5,
  },
  healthText: {
    fontSize: 11.5,
    fontWeight: '600',
  },
  heroEndpoint: {
    fontSize: 15,
    fontWeight: '600',
  },
  heroSub: {
    fontSize: 12,
    fontWeight: '400',
  },
  errorBanner: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    padding: 10,
    borderRadius: RADII.inset,
  },
  errorText: {
    flex: 1,
    fontSize: 12.5,
    fontWeight: '500',
  },
  qrButton: {
    flexDirection: 'row',
    alignItems: 'center',
    padding: 14,
    borderRadius: RADII.card,
    gap: 12,
  },
  qrIconBadge: {
    width: 40,
    height: 40,
    borderRadius: RADII.control,
    alignItems: 'center',
    justifyContent: 'center',
  },
  qrCopy: {
    flex: 1,
    gap: 2,
  },
  qrTitle: {
    fontSize: 15,
    fontWeight: '600',
  },
  qrSub: {
    fontSize: 12,
    fontWeight: '400',
  },
  formCard: {
    borderRadius: RADII.card,
    borderWidth: 1,
    padding: 15,
    gap: 13,
  },
  cardHeaderRow: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 7,
  },
  cardHeaderTitle: {
    fontSize: 14.5,
    fontWeight: '600',
  },
  fieldGroup: {
    gap: 5,
  },
  fieldLabel: {
    fontSize: 12,
    fontWeight: '500',
  },
  textInput: {
    height: 40,
    borderRadius: RADII.control,
    borderWidth: 1,
    paddingHorizontal: 11,
    fontSize: 13.5,
  },
  securityNoteRow: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 5,
    paddingLeft: 2,
  },
  securityNote: {
    fontSize: 11.5,
    fontWeight: '400',
  },
  feedbackBox: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    paddingHorizontal: 11,
    paddingVertical: 9,
    borderRadius: RADII.inset,
  },
  feedbackText: {
    flex: 1,
    fontSize: 12.5,
    fontWeight: '500',
  },
  formButtons: {
    flexDirection: 'row',
    gap: 10,
    marginTop: 2,
  },
  connectBtn: {
    flex: 1.25,
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'center',
    gap: 6,
    paddingVertical: 10,
    borderRadius: RADII.control,
  },
  connectBtnText: {
    fontSize: 13.5,
    fontWeight: '600',
  },
  demoBtn: {
    flex: 1,
    alignItems: 'center',
    justifyContent: 'center',
    paddingVertical: 10,
    borderRadius: RADII.control,
    borderWidth: 1,
  },
  demoBtnText: {
    fontSize: 13,
    fontWeight: '500',
  },
  themeRow: {
    flexDirection: 'row',
    gap: 8,
  },
  themeOption: {
    flex: 1,
    borderRadius: RADII.inset,
    padding: 9,
    gap: 6,
  },
  themePreview: {
    height: 44,
    borderRadius: RADII.control,
    padding: 7,
    flexDirection: 'row',
    alignItems: 'flex-end',
    justifyContent: 'space-between',
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: 'rgba(15, 23, 42, 0.1)',
  },
  previewBubble: {
    width: '60%',
    height: 16,
    borderRadius: 5,
  },
  previewDot: {
    width: 14,
    height: 14,
    borderRadius: 7,
  },
  themeOptionFooter: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
  },
  themeTitleRow: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 4,
  },
  themeTitle: {
    fontSize: 12,
    fontWeight: '600',
  },
  themeSubtitle: {
    fontSize: 10.5,
    fontWeight: '400',
  },
});
