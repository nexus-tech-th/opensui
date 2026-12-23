import React, { useEffect, useMemo, useState } from 'react';
import {
  Modal,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  View,
} from 'react-native';
import { Ionicons } from '@expo/vector-icons';
import * as Haptics from 'expo-haptics';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import Svg, { Path } from 'react-native-svg';
import { useOpenSui } from '../state/OpenSuiContext';
import { getCardShadow, getPalette, RADII } from '../theme';
import type { DropletShape, DropletVisual, MobileAgent } from '../types';
import { SuiDroplet3D } from './SuiDroplet3D';

export interface DropletStudioModalProps {
  visible: boolean;
  agent: MobileAgent | null;
  onClose: () => void;
  onSave: (agentId: string, droplet: DropletVisual) => void;
}

interface ShapeOption {
  id: DropletShape;
  label: string;
  previewPath: string;
}

interface MaterialOption {
  id: DropletVisual['material'];
  label: string;
  subtitle: string;
  icon: keyof typeof Ionicons.glyphMap;
}

interface ColorSwatch {
  id: string;
  name: string;
  primaryColor: string;
  coreColor: string;
}

interface AccessoryOption {
  id: NonNullable<DropletVisual['accessory']>;
  label: string;
  icon: keyof typeof Ionicons.glyphMap;
}

const SHAPE_OPTIONS: ShapeOption[] = [
  {
    id: 'classic_tear',
    label: 'Classic Tear',
    previewPath: 'M18 4 C23 12 31 18 31 24.5 C31 31 25.5 34 18 34 C10.5 34 5 31 5 24.5 C5 18 13 12 18 4 Z',
  },
  {
    id: 'chubby_mochi',
    label: 'Chubby Mochi',
    previewPath: 'M18 8 C26 8 33 15 33 23.5 C33 30.5 27.5 33.5 18 33.5 C8.5 33.5 3 30.5 3 23.5 C3 15 10 8 18 8 Z',
  },
  {
    id: 'aqua_jellyfish',
    label: 'Aqua Jellyfish',
    previewPath: 'M18 7 C26 7 32 13 32 21 C32 26 33 30 30 32 C28 33.5 25 31 22 33 C19.5 34 16.5 34 14 33 C11 31 8 33.5 6 32 C3 30 4 26 4 21 C4 13 10 7 18 7 Z',
  },
  {
    id: 'rain_spirit',
    label: 'Rain Spirit',
    previewPath: 'M18 2 C22 11 28 18 28 25 C28 31 23.5 34 18 34 C12.5 34 8 31 8 25 C8 18 14 11 18 2 Z',
  },
  {
    id: 'sui_dragon_chibi',
    label: 'Sui Dragon',
    previewPath: 'M18 5 C24 9 30 14 31 22 C31.8 28 27 33.5 18 33.5 C9 33.5 4.2 28 5 22 C6 14 12 9 18 5 Z',
  },
];

const MATERIAL_OPTIONS: MaterialOption[] = [
  {
    id: 'aqua_glass',
    label: 'Aqua Glass',
    subtitle: 'Glossy water + glow core',
    icon: 'water-outline',
  },
  {
    id: 'jelly_slime',
    label: 'Jelly Slime',
    subtitle: 'Squishy & bouncy gel',
    icon: 'sparkles-outline',
  },
  {
    id: 'plush_felt',
    label: 'Plush Felt',
    subtitle: 'Soft matte velvety coat',
    icon: 'cloud-outline',
  },
  {
    id: 'cyber_mercury',
    label: 'Cyber Mercury',
    subtitle: 'Liquid chrome sheen',
    icon: 'planet-outline',
  },
];

const COLOR_SWATCHES: ColorSwatch[] = [
  { id: 'sky', name: 'Glacier Sky', primaryColor: '#38BDF8', coreColor: '#BAE6FD' },
  { id: 'mint', name: 'Lagoon Mint', primaryColor: '#34D399', coreColor: '#A7F3D0' },
  { id: 'iris', name: 'Wisteria Mist', primaryColor: '#A78BFA', coreColor: '#DDD6FE' },
  { id: 'coral', name: 'Sakura Coral', primaryColor: '#FB7185', coreColor: '#FECDD3' },
  { id: 'citrus', name: 'Citrus Dew', primaryColor: '#FBBF24', coreColor: '#FDE68A' },
  { id: 'ocean', name: 'Deep Ocean', primaryColor: '#3B82F6', coreColor: '#93C5FD' },
];

const ACCESSORY_OPTIONS: AccessoryOption[] = [
  { id: 'none', label: 'None', icon: 'close-circle-outline' },
  { id: 'leaf', label: 'Leaf', icon: 'leaf-outline' },
  { id: 'glasses', label: 'Glasses', icon: 'glasses-outline' },
  { id: 'headphones', label: 'Headphones', icon: 'headset-outline' },
];

const STATUS_LABELS: Record<MobileAgent['status'], string> = {
  IDLE: 'Idle',
  THINKING: 'Thinking',
  CODING: 'Coding',
  VERIFYING: 'Verifying',
  WAITING_FOR_CHILDREN: 'Orchestrating',
  NEEDS_REVIEW: 'Needs Review',
  PAUSED: 'Paused',
  ERROR: 'Attention',
};

const DEFAULT_DRAFT: DropletVisual = {
  primaryColor: '#38BDF8',
  coreColor: '#BAE6FD',
  material: 'aqua_glass',
  shape: 'classic_tear',
  accessory: 'none',
};

export function DropletStudioModal({
  visible,
  agent,
  onClose,
  onSave,
}: DropletStudioModalProps): React.JSX.Element {
  const { themeMode } = useOpenSui();
  const palette = getPalette(themeMode);
  const cardShadow = getCardShadow(themeMode);
  const insets = useSafeAreaInsets();

  const [draft, setDraft] = useState<DropletVisual>(DEFAULT_DRAFT);

  useEffect(() => {
    if (visible && agent) {
      setDraft({
        primaryColor: agent.droplet.primaryColor,
        coreColor: agent.droplet.coreColor,
        material: agent.droplet.material,
        shape: agent.droplet.shape ?? 'classic_tear',
        accessory: agent.droplet.accessory ?? 'none',
      });
    }
  }, [visible, agent]);

  const activeShape: DropletShape = draft.shape ?? 'classic_tear';
  const activeAccessory = draft.accessory ?? 'none';

  const stageOrbitColors = useMemo<string[]>(() => {
    if (!agent || agent.status !== 'WAITING_FOR_CHILDREN') return [];
    return ['#34D399', '#A78BFA', '#FB7185'];
  }, [agent]);

  const handleSelectShape = (shape: DropletShape): void => {
    void Haptics.selectionAsync();
    setDraft((prev) => ({ ...prev, shape }));
  };

  const handleSelectMaterial = (material: DropletVisual['material']): void => {
    void Haptics.selectionAsync();
    setDraft((prev) => ({ ...prev, material }));
  };

  const handleSelectSwatch = (swatch: ColorSwatch): void => {
    void Haptics.selectionAsync();
    setDraft((prev) => ({
      ...prev,
      primaryColor: swatch.primaryColor,
      coreColor: swatch.coreColor,
    }));
  };

  const handleSelectAccessory = (accessory: NonNullable<DropletVisual['accessory']>): void => {
    void Haptics.selectionAsync();
    setDraft((prev) => ({ ...prev, accessory }));
  };

  const handleSave = (): void => {
    if (!agent) return;
    void Haptics.notificationAsync(Haptics.NotificationFeedbackType.Success);
    onSave(agent.id, draft);
    onClose();
  };

  const handleClose = (): void => {
    void Haptics.selectionAsync();
    onClose();
  };

  const stageTint = palette.stageStudio;

  return (
    <Modal
      visible={visible && agent !== null}
      animationType="slide"
      presentationStyle="pageSheet"
      onRequestClose={handleClose}
    >
      <View style={[styles.root, { backgroundColor: palette.stage }]}>
        <View style={styles.grabberWrap}>
          <View style={[styles.grabber, { backgroundColor: palette.borderStrong }]} />
        </View>

        {/* Header */}
        <View style={[styles.header, { borderBottomColor: palette.border }]}>
          <Pressable
            onPress={handleClose}
            hitSlop={10}
            style={[
              styles.headerIconBtn,
              {
                backgroundColor: palette.surface,
                borderColor: palette.borderStrong,
              },
            ]}
          >
            <Ionicons name="close" size={18} color={palette.ink2} />
          </Pressable>

          <View style={styles.headerCenter}>
            <Text style={[styles.headerTitle, { color: palette.ink }]}>
              Droplet Studio
            </Text>
            {agent && (
              <Text style={[styles.headerSubtitle, { color: palette.ink3 }]} numberOfLines={1}>
                {agent.name} · {agent.roleTitle}
              </Text>
            )}
          </View>

          <Pressable
            onPress={handleSave}
            style={({ pressed }) => [
              styles.saveBtn,
              { backgroundColor: palette.primary, opacity: pressed ? 0.85 : 1 },
            ]}
          >
            <Text style={[styles.saveBtnText, { color: palette.onPrimary }]}>Save</Text>
          </Pressable>
        </View>

        {/* Pinned Live 240×240 3D Stage (Web UI --stage-studio) */}
        {agent && (
          <View
            style={[
              styles.stageCard,
              cardShadow,
              {
                backgroundColor: stageTint,
                borderColor: palette.border,
              },
            ]}
          >
            <View
              style={[
                styles.statusBadge,
                {
                  backgroundColor: palette.surface,
                  borderColor: palette.border,
                },
              ]}
            >
              <View style={[styles.statusDot, { backgroundColor: draft.primaryColor }]} />
              <Text style={[styles.statusBadgeText, { color: palette.ink2 }]}>
                {STATUS_LABELS[agent.status]}
              </Text>
            </View>

            <View style={styles.stageViewport}>
              <SuiDroplet3D
                droplet={draft}
                status={agent.status}
                size={230}
                interactive
                orbitColors={stageOrbitColors}
              />
            </View>

            <View
              style={[
                styles.hintPill,
                {
                  backgroundColor: palette.surface,
                  borderColor: palette.border,
                },
              ]}
            >
              <Ionicons name="hand-left-outline" size={13} color={palette.ink2} />
              <Text style={[styles.hintText, { color: palette.ink2 }]}>
                Drag to spin 360° · Tap to poke
              </Text>
            </View>
          </View>
        )}

        {/* 4 Tactile Customizer Rows */}
        <ScrollView
          style={styles.scroll}
          contentContainerStyle={[
            styles.scrollContent,
            { paddingBottom: Math.max(insets.bottom, 20) + 12 },
          ]}
          showsVerticalScrollIndicator={false}
        >
          {/* 1. Shape */}
          <View style={styles.section}>
            <Text style={[styles.sectionLabel, { color: palette.ink2 }]}>1. Shape</Text>
            <ScrollView
              horizontal
              showsHorizontalScrollIndicator={false}
              contentContainerStyle={styles.horizontalRow}
            >
              {SHAPE_OPTIONS.map((option) => {
                const selected = activeShape === option.id;
                return (
                  <Pressable
                    key={option.id}
                    onPress={() => handleSelectShape(option.id)}
                    style={({ pressed }) => [
                      styles.shapeCard,
                      {
                        backgroundColor: selected ? palette.accentSoft : palette.surface,
                        borderColor: selected ? draft.primaryColor : palette.border,
                        transform: [{ scale: pressed ? 0.96 : 1 }],
                      },
                    ]}
                  >
                    <Svg width={36} height={36} viewBox="0 0 36 36">
                      <Path
                        d={option.previewPath}
                        fill={selected ? draft.primaryColor : palette.surfaceSunken}
                        stroke={selected ? draft.primaryColor : palette.ink3}
                        strokeWidth={selected ? 1.5 : 1.4}
                      />
                    </Svg>
                    <Text
                      style={[
                        styles.shapeLabel,
                        { color: selected ? palette.ink : palette.ink2 },
                      ]}
                      numberOfLines={1}
                    >
                      {option.label}
                    </Text>
                  </Pressable>
                );
              })}
            </ScrollView>
          </View>

          {/* 2. Material */}
          <View style={styles.section}>
            <Text style={[styles.sectionLabel, { color: palette.ink2 }]}>2. Material</Text>
            <View style={styles.materialGrid}>
              {MATERIAL_OPTIONS.map((option) => {
                const selected = draft.material === option.id;
                return (
                  <Pressable
                    key={option.id}
                    onPress={() => handleSelectMaterial(option.id)}
                    style={({ pressed }) => [
                      styles.materialCard,
                      {
                        backgroundColor: selected ? palette.accentSoft : palette.surface,
                        borderColor: selected ? draft.primaryColor : palette.border,
                        transform: [{ scale: pressed ? 0.97 : 1 }],
                      },
                    ]}
                  >
                    <View
                      style={[
                        styles.materialIconWrap,
                        {
                          backgroundColor: selected ? draft.primaryColor : palette.surfaceSunken,
                        },
                      ]}
                    >
                      <Ionicons
                        name={option.icon}
                        size={17}
                        color={selected ? '#FFFFFF' : palette.ink2}
                      />
                    </View>
                    <View style={styles.materialTextWrap}>
                      <Text
                        style={[
                          styles.materialTitle,
                          { color: selected ? palette.ink : palette.ink2 },
                        ]}
                        numberOfLines={1}
                      >
                        {option.label}
                      </Text>
                      <Text
                        style={[styles.materialSubtitle, { color: palette.ink3 }]}
                        numberOfLines={1}
                      >
                        {option.subtitle}
                      </Text>
                    </View>
                  </Pressable>
                );
              })}
            </View>
          </View>

          {/* 3. Color Palette */}
          <View style={styles.section}>
            <Text style={[styles.sectionLabel, { color: palette.ink2 }]}>3. Color Palette</Text>
            <View style={styles.swatchRow}>
              {COLOR_SWATCHES.map((swatch) => {
                const selected =
                  draft.primaryColor.toLowerCase() === swatch.primaryColor.toLowerCase();
                return (
                  <Pressable
                    key={swatch.id}
                    onPress={() => handleSelectSwatch(swatch)}
                    style={({ pressed }) => [
                      styles.swatchOuter,
                      {
                        borderColor: selected ? swatch.primaryColor : palette.border,
                        backgroundColor: selected ? `${swatch.primaryColor}20` : palette.surface,
                        transform: [{ scale: pressed ? 0.92 : 1 }],
                      },
                    ]}
                  >
                    <View
                      style={[
                        styles.swatchBubble,
                        { backgroundColor: swatch.primaryColor },
                      ]}
                    >
                      <View
                        style={[
                          styles.swatchCore,
                          { backgroundColor: swatch.coreColor },
                        ]}
                      />
                    </View>
                    {selected && (
                      <View style={[styles.swatchCheck, { backgroundColor: palette.ink }]}>
                        <Ionicons name="checkmark" size={10} color={palette.surface} />
                      </View>
                    )}
                  </Pressable>
                );
              })}
            </View>
          </View>

          {/* 4. Accessory */}
          <View style={styles.section}>
            <Text style={[styles.sectionLabel, { color: palette.ink2 }]}>4. Accessory</Text>
            <View style={styles.accessoryRow}>
              {ACCESSORY_OPTIONS.map((option) => {
                const selected = activeAccessory === option.id;
                return (
                  <Pressable
                    key={option.id}
                    onPress={() => handleSelectAccessory(option.id)}
                    style={({ pressed }) => [
                      styles.accessoryChip,
                      {
                        backgroundColor: selected ? palette.accentSoft : palette.surface,
                        borderColor: selected ? draft.primaryColor : palette.border,
                        transform: [{ scale: pressed ? 0.96 : 1 }],
                      },
                    ]}
                  >
                    <Ionicons
                      name={option.icon}
                      size={18}
                      color={selected ? draft.primaryColor : palette.ink2}
                    />
                    <Text
                      style={[
                        styles.accessoryLabel,
                        { color: selected ? palette.ink : palette.ink2 },
                      ]}
                      numberOfLines={1}
                    >
                      {option.label}
                    </Text>
                  </Pressable>
                );
              })}
            </View>
          </View>
        </ScrollView>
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
    paddingBottom: 6,
  },
  grabber: {
    width: 38,
    height: 4,
    borderRadius: 2,
  },
  header: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
    paddingHorizontal: 16,
    paddingBottom: 12,
    borderBottomWidth: StyleSheet.hairlineWidth,
  },
  headerIconBtn: {
    width: 34,
    height: 34,
    borderRadius: RADII.control,
    borderWidth: 1,
    alignItems: 'center',
    justifyContent: 'center',
  },
  headerCenter: {
    flex: 1,
    alignItems: 'center',
    paddingHorizontal: 8,
  },
  headerTitle: {
    fontSize: 16,
    fontWeight: '700',
    letterSpacing: -0.2,
  },
  headerSubtitle: {
    fontSize: 12,
    marginTop: 1,
  },
  saveBtn: {
    paddingHorizontal: 14,
    paddingVertical: 7,
    borderRadius: RADII.control,
  },
  saveBtnText: {
    fontSize: 13,
    fontWeight: '600',
  },
  stageCard: {
    marginHorizontal: 16,
    marginTop: 14,
    borderRadius: RADII.card,
    borderWidth: 1,
    paddingTop: 12,
    paddingBottom: 14,
    alignItems: 'center',
    justifyContent: 'center',
    position: 'relative',
  },
  statusBadge: {
    position: 'absolute',
    top: 12,
    right: 12,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
    paddingHorizontal: 8,
    paddingVertical: 4,
    borderRadius: RADII.chip,
    borderWidth: StyleSheet.hairlineWidth,
    zIndex: 2,
  },
  statusDot: {
    width: 7,
    height: 7,
    borderRadius: 3.5,
  },
  statusBadgeText: {
    fontSize: 11,
    fontWeight: '500',
  },
  stageViewport: {
    width: 240,
    height: 240,
    alignItems: 'center',
    justifyContent: 'center',
  },
  hintPill: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
    paddingHorizontal: 10,
    paddingVertical: 5,
    borderRadius: RADII.control,
    borderWidth: StyleSheet.hairlineWidth,
    marginTop: 2,
  },
  hintText: {
    fontSize: 11.5,
    fontWeight: '500',
  },
  scroll: {
    flex: 1,
    marginTop: 10,
  },
  scrollContent: {
    paddingHorizontal: 16,
    paddingTop: 6,
    gap: 16,
  },
  section: {
    gap: 8,
  },
  sectionLabel: {
    fontSize: 12,
    fontWeight: '600',
    letterSpacing: 0,
  },
  horizontalRow: {
    gap: 8,
    paddingRight: 4,
  },
  shapeCard: {
    width: 96,
    paddingVertical: 10,
    paddingHorizontal: 8,
    borderRadius: RADII.inset,
    borderWidth: 1,
    alignItems: 'center',
    gap: 6,
  },
  shapeLabel: {
    fontSize: 11.5,
    fontWeight: '500',
  },
  materialGrid: {
    flexDirection: 'row',
    flexWrap: 'wrap',
    gap: 8,
  },
  materialCard: {
    width: '48.6%',
    flexDirection: 'row',
    alignItems: 'center',
    gap: 10,
    padding: 10,
    borderRadius: RADII.inset,
    borderWidth: 1,
  },
  materialIconWrap: {
    width: 32,
    height: 32,
    borderRadius: RADII.control,
    alignItems: 'center',
    justifyContent: 'center',
  },
  materialTextWrap: {
    flex: 1,
    minWidth: 0,
  },
  materialTitle: {
    fontSize: 13,
    fontWeight: '600',
  },
  materialSubtitle: {
    fontSize: 10.5,
    marginTop: 1,
  },
  swatchRow: {
    flexDirection: 'row',
    justifyContent: 'space-between',
    gap: 8,
  },
  swatchOuter: {
    flex: 1,
    aspectRatio: 1,
    maxWidth: 52,
    borderRadius: RADII.inset,
    borderWidth: 1.5,
    alignItems: 'center',
    justifyContent: 'center',
    position: 'relative',
  },
  swatchBubble: {
    width: 30,
    height: 30,
    borderRadius: 15,
    alignItems: 'flex-start',
    justifyContent: 'flex-start',
    padding: 5,
  },
  swatchCore: {
    width: 10,
    height: 10,
    borderRadius: 5,
    opacity: 0.9,
  },
  swatchCheck: {
    position: 'absolute',
    bottom: -3,
    right: -3,
    width: 16,
    height: 16,
    borderRadius: 8,
    alignItems: 'center',
    justifyContent: 'center',
  },
  accessoryRow: {
    flexDirection: 'row',
    gap: 8,
  },
  accessoryChip: {
    flex: 1,
    paddingVertical: 10,
    paddingHorizontal: 6,
    borderRadius: RADII.inset,
    borderWidth: 1,
    alignItems: 'center',
    justifyContent: 'center',
    gap: 5,
  },
  accessoryLabel: {
    fontSize: 11.5,
    fontWeight: '500',
  },
});
