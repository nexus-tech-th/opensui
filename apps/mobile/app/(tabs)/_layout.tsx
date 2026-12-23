import React from 'react';
import { Platform, StyleSheet, View } from 'react-native';
import { Tabs } from 'expo-router';
import { Ionicons } from '@expo/vector-icons';
import { BlurView } from 'expo-blur';
import * as Haptics from 'expo-haptics';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { useOpenSui } from '../../src/state/OpenSuiContext';
import { getPalette } from '../../src/theme';

export default function TabsLayout() {
  const { themeMode, attention } = useOpenSui();
  const palette = getPalette(themeMode);
  const insets = useSafeAreaInsets();

  const pendingCount = attention.filter((item) => !item.resolved).length;
  const tabBarHeight = Platform.OS === 'ios' ? 54 + insets.bottom : 62 + Math.max(insets.bottom, 6);

  return (
    <Tabs
      screenOptions={{
        headerShown: false,
        tabBarActiveTintColor: palette.accent,
        tabBarInactiveTintColor: palette.ink3,
        tabBarLabelStyle: {
          fontSize: 11,
          fontWeight: '600',
          marginTop: -2,
          marginBottom: Platform.OS === 'ios' ? 0 : 4,
        },
        tabBarStyle: {
          position: 'absolute',
          height: tabBarHeight,
          paddingTop: 6,
          paddingBottom: Platform.OS === 'ios' ? insets.bottom : Math.max(insets.bottom, 6),
          borderTopWidth: StyleSheet.hairlineWidth,
          borderTopColor: palette.border,
          backgroundColor: Platform.OS === 'ios' ? 'transparent' : palette.tabBarBg,
          elevation: 0,
        },
        tabBarBackground: () =>
          Platform.OS === 'ios' ? (
            <BlurView
              intensity={themeMode === 'onsen' ? 65 : 80}
              tint={themeMode === 'onsen' ? 'dark' : 'light'}
              style={StyleSheet.absoluteFill}
            >
              <View
                style={[
                  StyleSheet.absoluteFill,
                  {
                    backgroundColor: palette.tabBarTintOverlay,
                  },
                ]}
              />
            </BlurView>
          ) : (
            <View style={[StyleSheet.absoluteFill, { backgroundColor: palette.tabBarBg }]} />
          ),
      }}
      screenListeners={{
        tabPress: () => {
          void Haptics.selectionAsync();
        },
      }}
    >
      <Tabs.Screen
        name="index"
        options={{
          title: 'Chats',
          tabBarIcon: ({ color, focused, size }) => (
            <Ionicons
              name={focused ? 'chatbubbles' : 'chatbubbles-outline'}
              size={size - 1}
              color={focused ? palette.accent : palette.ink3}
            />
          ),
        }}
      />
      <Tabs.Screen
        name="attention"
        options={{
          title: 'Needs You',
          tabBarBadge: pendingCount > 0 ? pendingCount : undefined,
          tabBarBadgeStyle: {
            backgroundColor: palette.dangerBg,
            color: palette.dangerFg,
            fontSize: 10,
            fontWeight: '700',
            minWidth: 18,
            height: 18,
            lineHeight: 17,
            borderRadius: 9,
          },
          tabBarIcon: ({ color, focused, size }) => (
            <Ionicons
              name={focused ? 'notifications' : 'notifications-outline'}
              size={size - 1}
              color={focused ? palette.accent : palette.ink3}
            />
          ),
        }}
      />
      <Tabs.Screen
        name="missions"
        options={{
          title: 'Missions',
          tabBarIcon: ({ color, focused, size }) => (
            <Ionicons
              name={focused ? 'git-network' : 'git-network-outline'}
              size={size - 1}
              color={focused ? palette.accent : palette.ink3}
            />
          ),
        }}
      />
      <Tabs.Screen
        name="quota"
        options={{
          title: 'Quota',
          tabBarIcon: ({ color, focused, size }) => (
            <Ionicons
              name={focused ? 'speedometer' : 'speedometer-outline'}
              size={size - 1}
              color={focused ? palette.accent : palette.ink3}
            />
          ),
        }}
      />
      <Tabs.Screen
        name="connect"
        options={{
          title: 'Connect',
          tabBarIcon: ({ color, focused, size }) => (
            <Ionicons
              name={focused ? 'shield-checkmark' : 'shield-checkmark-outline'}
              size={size - 1}
              color={focused ? palette.accent : palette.ink3}
            />
          ),
        }}
      />
    </Tabs>
  );
}
