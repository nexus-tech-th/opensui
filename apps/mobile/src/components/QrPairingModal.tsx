import React, { useEffect, useRef, useState } from 'react';
import {
  KeyboardAvoidingView,
  Modal,
  Platform,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
} from 'react-native';
import { Ionicons } from '@expo/vector-icons';
import { CameraView, useCameraPermissions, type BarcodeScanningResult } from 'expo-camera';
import * as Haptics from 'expo-haptics';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { useOpenSui } from '../state/OpenSuiContext';
import { getPalette } from '../theme';

export interface QrPairingModalProps {
  visible: boolean;
  onClose: () => void;
  onScanned: (rawPayload: string) => void;
}

const MONO_FONT = Platform.select({
  ios: 'Menlo',
  android: 'monospace',
  default: 'monospace',
});

export function QrPairingModal({
  visible,
  onClose,
  onScanned,
}: QrPairingModalProps): React.JSX.Element {
  const { themeMode } = useOpenSui();
  const palette = getPalette(themeMode);
  const insets = useSafeAreaInsets();
  const [permission, requestPermission] = useCameraPermissions();
  const [scanned, setScanned] = useState(false);
  const [manualPayload, setManualPayload] = useState('');
  const [manualError, setManualError] = useState<string | null>(null);
  const scanLockedRef = useRef(false);

  useEffect(() => {
    if (visible) {
      scanLockedRef.current = false;
      setScanned(false);
      setManualError(null);
    }
  }, [visible]);

  const handleBarcodeScanned = (result: BarcodeScanningResult): void => {
    if (scanLockedRef.current) return;
    const raw = result.data.trim();
    if (!raw) return;

    scanLockedRef.current = true;
    setScanned(true);
    void Haptics.notificationAsync(Haptics.NotificationFeedbackType.Success);
    onScanned(raw);
  };

  const handleManualSubmit = (): void => {
    const trimmed = manualPayload.trim();
    if (!trimmed) {
      setManualError('Paste an opensui://pair?... or https://...#signin=... link first.');
      void Haptics.notificationAsync(Haptics.NotificationFeedbackType.Warning);
      return;
    }
    setManualError(null);
    void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Medium);
    onScanned(trimmed);
  };

  const handleRequestCamera = (): void => {
    void Haptics.selectionAsync();
    void requestPermission();
  };

  const handleRescan = (): void => {
    void Haptics.selectionAsync();
    scanLockedRef.current = false;
    setScanned(false);
  };

  return (
    <Modal
      visible={visible}
      animationType="slide"
      presentationStyle="pageSheet"
      onRequestClose={onClose}
    >
      <KeyboardAvoidingView
        style={[styles.root, { backgroundColor: palette.stage }]}
        behavior={Platform.OS === 'ios' ? 'padding' : undefined}
      >
        <View style={styles.grabberWrap}>
          <View style={[styles.grabber, { backgroundColor: palette.borderStrong }]} />
        </View>

        {/* Header */}
        <View style={[styles.header, { borderBottomColor: palette.border }]}>
          <View style={styles.headerText}>
            <Text style={[styles.headerTitle, { color: palette.ink }]}>
              Pair OpenSUI Daemon
            </Text>
            <Text style={[styles.headerSubtitle, { color: palette.ink2 }]}>
              Scan the QR code in desktop Settings or paste the link below.
            </Text>
          </View>
          <Pressable
            onPress={onClose}
            accessibilityRole="button"
            accessibilityLabel="Close QR pairing modal"
            style={({ pressed }) => [
              styles.closeButton,
              { backgroundColor: palette.surfaceSunken, opacity: pressed ? 0.7 : 1 },
            ]}
          >
            <Ionicons name="close" size={20} color={palette.ink} />
          </Pressable>
        </View>

        <ScrollView
          style={styles.body}
          contentContainerStyle={[
            styles.bodyContent,
            { paddingBottom: Math.max(insets.bottom, 20) },
          ]}
          keyboardShouldPersistTaps="handled"
          showsVerticalScrollIndicator={false}
        >
          {/* Camera viewport / permission card */}
          {permission?.granted ? (
            <View style={styles.cameraCard}>
              <CameraView
                style={styles.camera}
                facing="back"
                barcodeScannerSettings={{ barcodeTypes: ['qr'] }}
                onBarcodeScanned={scanned ? undefined : handleBarcodeScanned}
              />
              {/* Soft viewfinder frame */}
              <View pointerEvents="none" style={[StyleSheet.absoluteFill, styles.overlay]}>
                <View style={styles.reticle}>
                  <View style={[styles.corner, styles.cornerTL, { borderColor: '#42C2EC' }]} />
                  <View style={[styles.corner, styles.cornerTR, { borderColor: '#42C2EC' }]} />
                  <View style={[styles.corner, styles.cornerBL, { borderColor: '#42C2EC' }]} />
                  <View style={[styles.corner, styles.cornerBR, { borderColor: '#42C2EC' }]} />
                </View>
                <View style={styles.scanHintPill}>
                  <Ionicons
                    name={scanned ? 'checkmark-circle' : 'qr-code-outline'}
                    size={15}
                    color="#FFFFFF"
                  />
                  <Text style={styles.scanHintText}>
                    {scanned ? 'QR captured — pairing…' : 'Align pairing QR inside the frame'}
                  </Text>
                </View>
              </View>

              {scanned && (
                <Pressable
                  onPress={handleRescan}
                  style={styles.rescanButton}
                >
                  <Ionicons name="refresh" size={14} color="#FFFFFF" />
                  <Text style={styles.rescanText}>Scan again</Text>
                </Pressable>
              )}
            </View>
          ) : (
            <View
              style={[
                styles.permissionCard,
                { backgroundColor: palette.surface, borderColor: palette.border },
              ]}
            >
              <View style={[styles.permissionIconWrap, { backgroundColor: palette.accentSoft }]}>
                <Ionicons name="camera-outline" size={30} color={palette.accent} />
              </View>
              <Text style={[styles.permissionTitle, { color: palette.ink }]}>
                Camera access needed for QR scan
              </Text>
              <Text style={[styles.permissionBody, { color: palette.ink2 }]}>
                {permission?.canAskAgain === false
                  ? 'Camera permission is turned off in Settings. Enable it for OpenSUI or use the manual pairing link below.'
                  : 'OpenSUI only uses the camera to scan your local daemon pairing QR code. No images are stored or uploaded.'}
              </Text>
              {permission?.canAskAgain !== false && (
                <Pressable
                  onPress={handleRequestCamera}
                  accessibilityRole="button"
                  style={({ pressed }) => [
                    styles.primaryButton,
                    {
                      backgroundColor: palette.accent,
                      opacity: pressed ? 0.85 : 1,
                    },
                  ]}
                >
                  <Ionicons name="scan-outline" size={18} color={palette.accentText} />
                  <Text style={[styles.primaryButtonText, { color: palette.accentText }]}>
                    Allow Camera Access
                  </Text>
                </Pressable>
              )}
            </View>
          )}

          {/* Manual fallback for Simulator or desktop copy-paste */}
          <View
            style={[
              styles.manualCard,
              { backgroundColor: palette.surface, borderColor: palette.border },
            ]}
          >
            <View style={styles.manualHeader}>
              <Ionicons name="link-outline" size={16} color={palette.accent} />
              <Text style={[styles.manualTitle, { color: palette.ink }]}>
                Manual Link / Simulator Fallback
              </Text>
            </View>
            <Text style={[styles.manualHint, { color: palette.ink2 }]}>
              Paste an{' '}
              <Text style={{ fontFamily: MONO_FONT, color: palette.ink }}>
                opensui://pair?...
              </Text>{' '}
              or{' '}
              <Text style={{ fontFamily: MONO_FONT, color: palette.ink }}>
                https://...#signin=...
              </Text>{' '}
              payload from your desktop daemon.
            </Text>

            <TextInput
              value={manualPayload}
              onChangeText={(text) => {
                setManualPayload(text);
                if (manualError) setManualError(null);
              }}
              placeholder="opensui://pair?url=https://...&token=..."
              placeholderTextColor={palette.ink3}
              autoCapitalize="none"
              autoCorrect={false}
              multiline
              style={[
                styles.input,
                {
                  backgroundColor: palette.surfaceSunken,
                  borderColor: manualError ? palette.bad : palette.border,
                  color: palette.ink,
                },
              ]}
            />

            {manualError && (
              <Text style={[styles.errorText, { color: palette.bad }]}>
                {manualError}
              </Text>
            )}

            <Pressable
              onPress={handleManualSubmit}
              accessibilityRole="button"
              style={({ pressed }) => [
                styles.manualButton,
                {
                  backgroundColor: palette.ink,
                  opacity: pressed ? 0.85 : 1,
                },
              ]}
            >
              <Ionicons name="arrow-forward-circle-outline" size={18} color={palette.surface} />
              <Text style={[styles.manualButtonText, { color: palette.surface }]}>
                Pair with Link
              </Text>
            </Pressable>
          </View>
        </ScrollView>
      </KeyboardAvoidingView>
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
  headerText: {
    flex: 1,
    gap: 3,
  },
  headerTitle: {
    fontSize: 18,
    fontWeight: '700',
    letterSpacing: -0.3,
  },
  headerSubtitle: {
    fontSize: 13,
    lineHeight: 18,
  },
  closeButton: {
    width: 34,
    height: 34,
    borderRadius: 17,
    alignItems: 'center',
    justifyContent: 'center',
  },
  body: {
    flex: 1,
  },
  bodyContent: {
    paddingHorizontal: 18,
    paddingTop: 16,
    gap: 16,
  },
  cameraCard: {
    height: 310,
    borderRadius: 22,
    overflow: 'hidden',
    backgroundColor: '#07111C',
  },
  camera: {
    flex: 1,
  },
  overlay: {
    alignItems: 'center',
    justifyContent: 'center',
    gap: 20,
    backgroundColor: 'rgba(7, 17, 28, 0.25)',
  },
  reticle: {
    width: 196,
    height: 196,
    position: 'relative',
  },
  corner: {
    position: 'absolute',
    width: 34,
    height: 34,
  },
  cornerTL: {
    top: 0,
    left: 0,
    borderTopWidth: 4,
    borderLeftWidth: 4,
    borderTopLeftRadius: 14,
  },
  cornerTR: {
    top: 0,
    right: 0,
    borderTopWidth: 4,
    borderRightWidth: 4,
    borderTopRightRadius: 14,
  },
  cornerBL: {
    bottom: 0,
    left: 0,
    borderBottomWidth: 4,
    borderLeftWidth: 4,
    borderBottomLeftRadius: 14,
  },
  cornerBR: {
    bottom: 0,
    right: 0,
    borderBottomWidth: 4,
    borderRightWidth: 4,
    borderBottomRightRadius: 14,
  },
  scanHintPill: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
    paddingHorizontal: 12,
    paddingVertical: 7,
    borderRadius: 999,
    backgroundColor: 'rgba(7, 17, 28, 0.72)',
  },
  scanHintText: {
    color: '#FFFFFF',
    fontSize: 12.5,
    fontWeight: '600',
  },
  rescanButton: {
    position: 'absolute',
    top: 14,
    right: 14,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 5,
    paddingHorizontal: 10,
    paddingVertical: 6,
    borderRadius: 999,
    backgroundColor: 'rgba(7, 17, 28, 0.78)',
  },
  rescanText: {
    color: '#FFFFFF',
    fontSize: 12,
    fontWeight: '600',
  },
  permissionCard: {
    borderRadius: 22,
    borderWidth: 1,
    padding: 22,
    alignItems: 'center',
    gap: 12,
  },
  permissionIconWrap: {
    width: 60,
    height: 60,
    borderRadius: 30,
    alignItems: 'center',
    justifyContent: 'center',
  },
  permissionTitle: {
    fontSize: 16,
    fontWeight: '700',
    textAlign: 'center',
  },
  permissionBody: {
    fontSize: 13.5,
    lineHeight: 20,
    textAlign: 'center',
  },
  primaryButton: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'center',
    gap: 8,
    paddingHorizontal: 18,
    paddingVertical: 13,
    borderRadius: 16,
    marginTop: 4,
  },
  primaryButtonText: {
    fontSize: 14.5,
    fontWeight: '700',
  },
  manualCard: {
    borderRadius: 20,
    borderWidth: 1,
    padding: 16,
    gap: 10,
  },
  manualHeader: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 7,
  },
  manualTitle: {
    fontSize: 14.5,
    fontWeight: '700',
  },
  manualHint: {
    fontSize: 12.5,
    lineHeight: 18,
  },
  input: {
    borderRadius: 14,
    borderWidth: 1,
    paddingHorizontal: 12,
    paddingVertical: 11,
    fontSize: 12.5,
    fontFamily: MONO_FONT,
    minHeight: 72,
    textAlignVertical: 'top',
  },
  errorText: {
    fontSize: 12.5,
    fontWeight: '600',
  },
  manualButton: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'center',
    gap: 8,
    paddingVertical: 13,
    borderRadius: 14,
  },
  manualButtonText: {
    fontSize: 14,
    fontWeight: '700',
  },
});
