import React, { useEffect } from 'react';
import { Appearance } from 'react-native';
import { Stack } from 'expo-router';
import { StatusBar } from 'expo-status-bar';
import { SafeAreaProvider } from 'react-native-safe-area-context';
import { OpenSuiProvider, useOpenSui } from '../src/state/OpenSuiContext';
import { getPalette } from '../src/theme';

function RootNavigator() {
  const { themeMode } = useOpenSui();
  const palette = getPalette(themeMode);

  useEffect(() => {
    Appearance.setColorScheme(themeMode === 'onsen' ? 'dark' : 'light');
  }, [themeMode]);

  return (
    <>
      <StatusBar style={themeMode === 'onsen' ? 'light' : 'dark'} animated />
      <Stack
        screenOptions={{
          headerShown: false,
          headerBackTitle: 'Back',
          gestureEnabled: true,
          contentStyle: { backgroundColor: palette.stage },
        }}
      >
        <Stack.Screen
          name="(tabs)"
          options={{
            headerShown: false,
            headerBackTitle: 'Back',
          }}
        />
        <Stack.Screen
          name="chat/[threadId]"
          options={{
            headerShown: false,
            headerBackTitle: 'Back',
            gestureEnabled: true,
            animation: 'default',
          }}
        />
      </Stack>
    </>
  );
}

export default function RootLayout() {
  return (
    <SafeAreaProvider>
      <OpenSuiProvider>
        <RootNavigator />
      </OpenSuiProvider>
    </SafeAreaProvider>
  );
}
