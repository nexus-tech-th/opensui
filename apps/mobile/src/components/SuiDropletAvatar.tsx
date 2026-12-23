import React, { useEffect, useRef } from 'react';
import { Animated, Easing, StyleSheet, View } from 'react-native';
import Svg, { Circle, Defs, Ellipse, LinearGradient, Path, Stop } from 'react-native-svg';
import type { AgentStatus, DropletVisual } from '../types';

export interface SuiDropletAvatarProps {
  droplet: DropletVisual;
  status?: AgentStatus;
  size?: number;
  orbitColors?: string[];
}

/**
 * Cute native living "Sui Droplet" (น้องหยดน้ำ) mascot rendered in React Native SVG
 * with smooth 60fps native breathing, active bounce, and orbital mini-droplets.
 */
export function SuiDropletAvatar({
  droplet,
  status = 'IDLE',
  size = 48,
  orbitColors = [],
}: SuiDropletAvatarProps) {
  const breathe = useRef(new Animated.Value(0)).current;
  const orbit = useRef(new Animated.Value(0)).current;

  const isActive =
    status === 'CODING' ||
    status === 'VERIFYING' ||
    status === 'THINKING' ||
    status === 'WAITING_FOR_CHILDREN';
  const isPaused = status === 'PAUSED';

  useEffect(() => {
    const duration = isActive ? 1100 : isPaused ? 3000 : 2100;
    const anim = Animated.loop(
      Animated.sequence([
        Animated.timing(breathe, {
          toValue: 1,
          duration,
          easing: Easing.inOut(Easing.sin),
          useNativeDriver: true,
        }),
        Animated.timing(breathe, {
          toValue: 0,
          duration,
          easing: Easing.inOut(Easing.sin),
          useNativeDriver: true,
        }),
      ]),
    );
    anim.start();
    return () => anim.stop();
  }, [breathe, isActive, isPaused]);

  useEffect(() => {
    if (orbitColors.length === 0) return;
    const spin = Animated.loop(
      Animated.timing(orbit, {
        toValue: 1,
        duration: 4200,
        easing: Easing.linear,
        useNativeDriver: true,
      }),
    );
    spin.start();
    return () => spin.stop();
  }, [orbit, orbitColors.length]);

  const translateY = breathe.interpolate({
    inputRange: [0, 1],
    outputRange: [0, isActive ? -3 : -1.5],
  });
  const scaleY = breathe.interpolate({
    inputRange: [0, 1],
    outputRange: [1, isActive ? 1.06 : 1.03],
  });
  const scaleX = breathe.interpolate({
    inputRange: [0, 1],
    outputRange: [1, isActive ? 0.96 : 0.98],
  });
  const orbitRotate = orbit.interpolate({
    inputRange: [0, 1],
    outputRange: ['0deg', '360deg'],
  });

  const gradId = `sui_${droplet.primaryColor.replace(/[^a-zA-Z0-9]/g, '')}_${size}`;

  return (
    <View style={[styles.container, { width: size, height: size }]}>
      {orbitColors.length > 0 && (
        <Animated.View
          pointerEvents="none"
          style={[
            StyleSheet.absoluteFill,
            { transform: [{ rotate: orbitRotate }] },
          ]}
        >
          {orbitColors.slice(0, 3).map((color, idx) => {
            const angle = (idx / Math.min(orbitColors.length, 3)) * Math.PI * 2;
            const r = size * 0.44;
            const cx = size / 2 + Math.cos(angle) * r - 4;
            const cy = size / 2 + Math.sin(angle) * r - 4;
            return (
              <View
                key={`${color}_${idx}`}
                style={[
                  styles.orb,
                  {
                    backgroundColor: color,
                    left: cx,
                    top: cy,
                  },
                ]}
              />
            );
          })}
        </Animated.View>
      )}
      <Animated.View
        style={{
          transform: [{ translateY }, { scaleX }, { scaleY }],
        }}
      >
        <Svg width={size} height={size} viewBox="0 0 64 64">
          <Defs>
            <LinearGradient id={gradId} x1="20%" y1="10%" x2="80%" y2="95%">
              <Stop offset="0%" stopColor={droplet.coreColor} stopOpacity="1" />
              <Stop offset="100%" stopColor={droplet.primaryColor} stopOpacity="1" />
            </LinearGradient>
          </Defs>
          {/* Soft droplet silhouette */}
          <Path
            d="M32 6 C39 18 53 28 53 41 C53 52.6 43.6 59 32 59 C20.4 59 11 52.6 11 41 C11 28 25 18 32 6 Z"
            fill={`url(#${gradId})`}
          />
          {/* Specular water gloss */}
          <Ellipse cx="24" cy="30" rx="5.5" ry="9" fill="#FFFFFF" fillOpacity="0.34" transform="rotate(-18 24 30)" />
          <Circle cx="21" cy="21" r="2.2" fill="#FFFFFF" fillOpacity="0.52" />

          {/* Friendly eyes */}
          {isPaused ? (
            <>
              <Path d="M21 40 Q24 43 27 40" stroke="#0E2439" strokeWidth="2.4" strokeLinecap="round" fill="none" />
              <Path d="M37 40 Q40 43 43 40" stroke="#0E2439" strokeWidth="2.4" strokeLinecap="round" fill="none" />
            </>
          ) : (
            <>
              <Circle cx="24" cy="39" r="3" fill="#0E2439" />
              <Circle cx="40" cy="39" r="3" fill="#0E2439" />
              <Circle cx="25" cy="38" r="1" fill="#FFFFFF" />
              <Circle cx="41" cy="38" r="1" fill="#FFFFFF" />
            </>
          )}

          {/* Warm blush cheeks */}
          <Ellipse cx="18.5" cy="43.5" rx="3.2" ry="1.8" fill="#FF8FA3" fillOpacity="0.45" />
          <Ellipse cx="45.5" cy="43.5" rx="3.2" ry="1.8" fill="#FF8FA3" fillOpacity="0.45" />

          {/* Smile */}
          {status === 'NEEDS_REVIEW' ? (
            <Circle cx="32" cy="45" r="2.2" fill="#0E2439" />
          ) : (
            <Path
              d="M28.5 44.5 Q32 48 35.5 44.5"
              stroke="#0E2439"
              strokeWidth="2.1"
              strokeLinecap="round"
              fill="none"
            />
          )}

          {/* Optional accessory */}
          {droplet.accessory === 'leaf' && (
            <Path
              d="M33 8 C39 3 46 5 44 11 C40 12 36 11 33 8 Z"
              fill="#38B27A"
            />
          )}
          {droplet.accessory === 'glasses' && (
            <>
              <Circle cx="24" cy="39" r="5.5" stroke="#0E2439" strokeWidth="1.6" fill="none" />
              <Circle cx="40" cy="39" r="5.5" stroke="#0E2439" strokeWidth="1.6" fill="none" />
              <Path d="M29.5 39 L34.5 39" stroke="#0E2439" strokeWidth="1.6" />
            </>
          )}
        </Svg>
      </Animated.View>
    </View>
  );
}

const styles = StyleSheet.create({
  container: {
    alignItems: 'center',
    justifyContent: 'center',
  },
  orb: {
    position: 'absolute',
    width: 8,
    height: 8,
    borderRadius: 4,
    shadowColor: '#000',
    shadowOpacity: 0.2,
    shadowRadius: 2,
    shadowOffset: { width: 0, height: 1 },
  },
});
