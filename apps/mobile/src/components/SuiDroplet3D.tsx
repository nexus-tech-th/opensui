import React, { useEffect, useMemo, useRef, useState } from 'react';
import { StyleSheet, View } from 'react-native';
import { DomWebView, type DomWebViewRef } from '@expo/dom-webview';
import * as Haptics from 'expo-haptics';
import type { AgentStatus, DropletShape, DropletVisual } from '../types';
import { SuiDropletAvatar } from './SuiDropletAvatar';

export interface SuiDroplet3DProps {
  droplet: DropletVisual;
  status?: AgentStatus;
  size?: number;
  orbitColors?: string[];
  interactive?: boolean;
  onPress?: () => void;
}

interface DropletShaderState {
  primary: [number, number, number];
  core: [number, number, number];
  shape: number;
  material: number;
  accessory: number;
  status: number;
  orbits: Array<[number, number, number]>;
  interactive: boolean;
}

function hexToRgb01(hex: string): [number, number, number] {
  const cleaned = hex.replace('#', '').trim();
  const full =
    cleaned.length === 3
      ? cleaned
          .split('')
          .map((c) => `${c}${c}`)
          .join('')
      : cleaned;
  if (full.length !== 6) return [0.22, 0.74, 0.97];
  const r = Number.parseInt(full.slice(0, 2), 16);
  const g = Number.parseInt(full.slice(2, 4), 16);
  const b = Number.parseInt(full.slice(4, 6), 16);
  if (Number.isNaN(r) || Number.isNaN(g) || Number.isNaN(b)) {
    return [0.22, 0.74, 0.97];
  }
  return [r / 255, g / 255, b / 255];
}

function shapeIndex(shape?: DropletShape): number {
  switch (shape) {
    case 'chubby_mochi':
      return 1;
    case 'aqua_jellyfish':
      return 2;
    case 'rain_spirit':
      return 3;
    case 'sui_dragon_chibi':
      return 4;
    default:
      return 0;
  }
}

function materialIndex(material: DropletVisual['material']): number {
  switch (material) {
    case 'jelly_slime':
      return 1;
    case 'plush_felt':
      return 2;
    case 'cyber_mercury':
      return 3;
    default:
      return 0;
  }
}

function accessoryIndex(accessory?: DropletVisual['accessory']): number {
  switch (accessory) {
    case 'leaf':
      return 1;
    case 'glasses':
      return 2;
    case 'headphones':
      return 3;
    default:
      return 0;
  }
}

function statusIndex(status: AgentStatus): number {
  if (status === 'PAUSED') return 2;
  if (status === 'NEEDS_REVIEW') return 3;
  if (
    status === 'CODING' ||
    status === 'VERIFYING' ||
    status === 'THINKING' ||
    status === 'WAITING_FOR_CHILDREN'
  ) {
    return 1;
  }
  return 0;
}

function buildStatePayload(
  droplet: DropletVisual,
  status: AgentStatus,
  orbitColors: string[],
  interactive: boolean,
): DropletShaderState {
  return {
    primary: hexToRgb01(droplet.primaryColor),
    core: hexToRgb01(droplet.coreColor),
    shape: shapeIndex(droplet.shape),
    material: materialIndex(droplet.material),
    accessory: accessoryIndex(droplet.accessory),
    status: statusIndex(status),
    orbits: orbitColors.slice(0, 3).map(hexToRgb01),
    interactive,
  };
}

/**
 * Generates a 100% self-contained, zero-network WebGL2 volumetric 3D SDF raymarching
 * renderer for OpenSUI's 3D "น้องหยดน้ำ" (Sui Droplet).
 * Runs natively on Metal-backed WebGL2 inside Expo's DomWebView with full alpha transparency,
 * 5 analytical shapes, 4 physical/artistic materials, 3D face + accessories, 3D orbital
 * subagent mini-droplets, 360° touch-drag spin, and squishy tap-to-poke physics.
 */
function buildDropletHtml(initialState: DropletShaderState): string {
  const stateJson = JSON.stringify(initialState);
  return `<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1,maximum-scale=1,user-scalable=no" />
<style>
  html, body {
    margin: 0;
    padding: 0;
    width: 100%;
    height: 100%;
    overflow: hidden;
    background: transparent !important;
    touch-action: none;
    -webkit-user-select: none;
    user-select: none;
  }
  canvas {
    display: block;
    width: 100%;
    height: 100%;
    background: transparent;
  }
</style>
</head>
<body>
<canvas id="c"></canvas>
<script>
(function() {
  const canvas = document.getElementById('c');
  const gl = canvas.getContext('webgl2', { alpha: true, antialias: true, premultipliedAlpha: true })
          || canvas.getContext('webgl', { alpha: true, antialias: true, premultipliedAlpha: true });
  const post = (msg) => {
    try {
      if (window.ReactNativeWebView && window.ReactNativeWebView.postMessage) {
        window.ReactNativeWebView.postMessage(String(msg));
      }
    } catch (_) {}
  };
  if (!gl) {
    post('error');
    return;
  }

  let S = ${stateJson};

  const vsSrc = \`
    attribute vec2 aPos;
    varying vec2 vUv;
    void main() {
      vUv = aPos;
      gl_Position = vec4(aPos, 0.0, 1.0);
    }
  \`;

  const fsSrc = \`
    precision highp float;
    varying vec2 vUv;

    uniform vec2 uRes;
    uniform float uTime;
    uniform vec3 uPrimary;
    uniform vec3 uCore;
    uniform float uShape;
    uniform float uMaterial;
    uniform float uAccessory;
    uniform float uStatus;
    uniform vec2 uRot;
    uniform float uPoke;
    uniform float uOrbitCount;
    uniform vec3 uOrbit0;
    uniform vec3 uOrbit1;
    uniform vec3 uOrbit2;

    mat2 rot2(float a) {
      float c = cos(a), s = sin(a);
      return mat2(c, -s, s, c);
    }

    float smin(float a, float b, float k) {
      float h = clamp(0.5 + 0.5 * (b - a) / k, 0.0, 1.0);
      return mix(b, a, h) - k * h * (1.0 - h);
    }

    float sdSphere(vec3 p, float r) {
      return length(p) - r;
    }

    float sdCapsule(vec3 p, vec3 a, vec3 b, float r) {
      vec3 pa = p - a, ba = b - a;
      float h = clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0);
      return length(pa - ba * h) - r;
    }

    float sdTorus(vec3 p, vec2 t) {
      vec2 q = vec2(length(p.xy) - t.x, p.z);
      return length(q) - t.y;
    }

    // Smooth 3D droplet body SDF for all 5 OpenSUI shapes
    float sdDropletBody(vec3 p) {
      // Soft squash-and-stretch breathing + poke bounce
      float active = (uStatus > 0.5 && uStatus < 1.5) ? 1.0 : 0.0;
      float paused = (uStatus > 1.5 && uStatus < 2.5) ? 1.0 : 0.0;
      float jelly = (uMaterial > 0.5 && uMaterial < 1.5) ? 1.35 : 1.0;
      float spd = mix(1.85, 3.2, active) * mix(1.0, 0.55, paused);
      float amp = mix(0.032, 0.056, active) * jelly;
      float breath = sin(uTime * spd);
      float sy = max(0.75, 1.0 + breath * amp - uPoke * 0.14);
      float sxz = max(0.78, 1.0 - breath * amp * 0.6 + uPoke * 0.11);

      vec3 q = p;
      q.y -= sin(uTime * spd * 0.85) * mix(0.04, 0.075, active) + uPoke * 0.05;
      q.x /= sxz;
      q.z /= sxz;
      q.y /= sy;

      // Slight front-to-back flatten for friendly face plane
      q.z *= 1.06;

      if (uShape < 0.5) {
        // 0: Classic Tear (round bottom + silky pointed water peak)
        float t = clamp((q.y + 0.82) / 1.72, 0.0, 1.0);
        float pinch = mix(1.02, 0.20, pow(t, 1.65));
        vec3 d = vec3(q.x / pinch, (q.y + 0.10) * 0.90, q.z / pinch);
        float base = length(d) - 0.78;
        float seat = -(q.y + 0.80);
        return smin(base, max(base, seat + 0.18), 0.16) * 0.62;
      } else if (uShape < 1.5) {
        // 1: Chubby Mochi (plump, cozy rounded cushion + tiny top crown)
        vec3 d = vec3(q.x * 0.88, (q.y + 0.08) * 1.12, q.z * 0.94);
        float body = length(d) - 0.82;
        float crown = sdSphere(q - vec3(0.0, 0.62, 0.0), 0.24);
        return smin(body, crown, 0.34) * 0.78;
      } else if (uShape < 2.5) {
        // 2: Aqua Jellyfish (smooth dome + 8 scalloped skirt lobes)
        vec3 d = vec3(q.x * 0.94, (q.y + 0.04) * 1.02, q.z * 0.96);
        float ang = atan(q.x, q.z);
        float skirt = smoothstep(-0.18, -0.68, q.y);
        float lobe = cos(ang * 8.0) * 0.075 * skirt;
        return (length(d) - (0.80 + lobe)) * 0.72;
      } else if (uShape < 3.5) {
        // 3: Rain Spirit (tall slender tear)
        float t = clamp((q.y + 0.88) / 1.88, 0.0, 1.0);
        float pinch = mix(0.88, 0.15, pow(t, 1.75));
        vec3 d = vec3(q.x / pinch, (q.y + 0.08) * 0.84, q.z / pinch);
        return (length(d) - 0.76) * 0.56;
      } else {
        // 4: Sui Dragon Chibi (cute droplet + twin chibi ear/horns)
        float t = clamp((q.y + 0.82) / 1.72, 0.0, 1.0);
        float pinch = mix(1.0, 0.42, pow(t, 2.0));
        vec3 d = vec3(q.x / pinch, (q.y + 0.10) * 0.96, q.z / pinch);
        float body = (length(d) - 0.78) * 0.66;
        vec3 hp = vec3(abs(q.x), q.y, q.z);
        float horn = sdCapsule(hp, vec3(0.32, 0.56, -0.04), vec3(0.54, 0.86, -0.10), 0.10);
        return smin(body, horn, 0.12);
      }
    }

    // Scene map returning vec2(dist, matId)
    // matId: 1=body, 2=eye, 3=sparkle, 4=blush, 5=mouth, 6=leaf, 7=frame/band, 8=orbit0, 9=orbit1, 10=orbit2
    vec2 opU(vec2 a, vec2 b) {
      return (a.x < b.x) ? a : b;
    }

    vec3 applyBodyTransform(vec3 p) {
      float active = (uStatus > 0.5 && uStatus < 1.5) ? 1.0 : 0.0;
      float paused = (uStatus > 1.5 && uStatus < 2.5) ? 1.0 : 0.0;
      float yaw = uRot.x + sin(uTime * 0.72) * mix(0.12, 0.20, active);
      float pitch = uRot.y + paused * 0.12;
      float roll = sin(uTime * 0.92) * mix(0.03, 0.055, active);
      p.xy = rot2(roll) * p.xy;
      p.xz = rot2(-yaw) * p.xz;
      p.yz = rot2(-pitch) * p.yz;
      return p;
    }

    vec2 mapScene(vec3 wp) {
      vec3 p = applyBodyTransform(wp);
      vec2 res = vec2(sdDropletBody(p), 1.0);

      // Face anchor height per shape
      float faceY = -0.22;
      float faceZ = 0.72;
      if (uShape > 0.5 && uShape < 1.5) { faceY = -0.08; faceZ = 0.77; }
      else if (uShape > 1.5 && uShape < 2.5) { faceY = -0.02; faceZ = 0.76; }
      else if (uShape > 2.5 && uShape < 3.5) { faceY = -0.28; faceZ = 0.62; }
      else if (uShape > 3.5) { faceY = -0.14; faceZ = 0.74; }

      // Adjust face offset for vertical float
      float active = (uStatus > 0.5 && uStatus < 1.5) ? 1.0 : 0.0;
      float paused = (uStatus > 1.5 && uStatus < 2.5) ? 1.0 : 0.0;
      float spd = mix(1.85, 3.2, active) * mix(1.0, 0.55, paused);
      float floatY = sin(uTime * spd * 0.85) * mix(0.04, 0.075, active) + uPoke * 0.05;
      vec3 fp = p;
      fp.y -= floatY;

      // Smooth periodic blink
      float blinkPhase = mod(uTime, 4.0);
      float blinkClosed = (paused > 0.5 || (blinkPhase > 3.84 && blinkPhase < 3.98)) ? 1.0 : 0.0;

      // Eyes (symmetrical on X)
      vec3 ep = vec3(abs(fp.x) - 0.22, fp.y - faceY, fp.z - faceZ);
      if (blinkClosed > 0.5) {
        float lid = sdCapsule(ep, vec3(-0.07, 0.01, 0.0), vec3(0.07, 0.01, 0.0), 0.024);
        res = opU(res, vec2(lid, 2.0));
      } else {
        vec3 es = ep * vec3(1.12, 0.90, 1.85);
        float eye = (length(es) - 0.105) * 0.55;
        res = opU(res, vec2(eye, 2.0));
        // Glossy eye sparkle catchlight
        float sp1 = sdSphere(ep - vec3(0.028, 0.038, 0.055), 0.029);
        res = opU(res, vec2(sp1, 3.0));
      }

      // Warm rosy cheeks
      vec3 cp = vec3(abs(fp.x) - 0.36, fp.y - (faceY - 0.11), fp.z - (faceZ - 0.09));
      float cheek = (length(cp * vec3(0.82, 1.35, 1.8)) - 0.088) * 0.6;
      res = opU(res, vec2(cheek, 4.0));

      // Cute smile or curious 'o' mouth (NEEDS_REVIEW)
      vec3 mp = vec3(fp.x, fp.y - (faceY - 0.13), fp.z - (faceZ + 0.02));
      if (uStatus > 2.5) {
        float om = sdTorus(mp, vec2(0.045, 0.018));
        res = opU(res, vec2(om, 5.0));
      } else {
        // Curved smile arc
        vec3 sm = mp;
        sm.y -= 0.04;
        float arc = length(vec2(abs(sm.x) - 0.0, sm.y + 0.055 * cos(clamp(sm.x * 9.0, -1.5, 1.5))));
        float smile = length(vec2(max(abs(sm.x) - 0.085, 0.0), length(vec2(sm.y + 0.04 - sm.x * sm.x * 2.8, sm.z)))) - 0.021;
        res = opU(res, vec2(smile, 5.0));
      }

      // Accessories
      if (uAccessory > 0.5 && uAccessory < 1.5) {
        // 1: Cute green sprout + leaf on top
        float topY = (uShape > 0.5 && uShape < 2.5) ? 0.78 : 0.90;
        vec3 lp = fp - vec3(0.0, topY, 0.0);
        float stem = sdCapsule(lp, vec3(0.0, -0.05, 0.0), vec3(0.06, 0.14, 0.0), 0.025);
        vec3 bl = lp - vec3(0.19, 0.17, 0.02);
        bl.xy = rot2(0.35) * bl.xy;
        float blade = (length(bl * vec3(0.75, 2.8, 1.45)) - 0.15) * 0.35;
        res = opU(res, vec2(min(stem, blade), 6.0));
      } else if (uAccessory > 1.5 && uAccessory < 2.5) {
        // 2: Round dark-frame glasses
        vec3 gp = vec3(abs(fp.x) - 0.22, fp.y - faceY, fp.z - (faceZ + 0.07));
        float ring = sdTorus(gp, vec2(0.145, 0.022));
        float bridge = sdCapsule(fp - vec3(0.0, faceY, faceZ + 0.07), vec3(-0.08, 0.0, 0.0), vec3(0.08, 0.0, 0.0), 0.018);
        res = opU(res, vec2(min(ring, bridge), 7.0));
      } else if (uAccessory > 2.5) {
        // 3: Cozy headphones
        vec3 hp = fp - vec3(0.0, 0.02, 0.0);
        float band = sdTorus(vec3(hp.x, max(hp.y, 0.0), hp.z), vec2(0.92, 0.045));
        if (hp.y < 0.0) band = 10.0;
        vec3 cupP = vec3(abs(hp.x) - 0.88, hp.y + 0.05, hp.z);
        float cup = (length(cupP * vec3(1.8, 0.85, 0.95)) - 0.21) * 0.55;
        res = opU(res, vec2(min(band, cup), 7.0));
      }

      // 3D Orbital mini-droplets (in world space around main droplet!)
      for (int i = 0; i < 3; i++) {
        if (float(i) >= uOrbitCount) break;
        float fi = float(i);
        float ang = uTime * (1.25 + fi * 0.28) + fi * 2.094;
        float rad = 1.24 + fi * 0.06;
        vec3 op = vec3(cos(ang) * rad, sin(ang * 2.0) * 0.14 + floatY * 0.4, sin(ang) * rad);
        op.yz = rot2(0.32 - fi * 0.25) * op.yz;
        vec3 q = wp - op;
        float orb = sdSphere(q, 0.125);
        res = opU(res, vec2(orb, 8.0 + fi));
      }

      return res;
    }

    vec3 calcNormal(vec3 p) {
      vec2 e = vec2(0.0025, -0.0025);
      return normalize(
        e.xyy * mapScene(p + e.xyy).x +
        e.yyx * mapScene(p + e.yyx).x +
        e.yxy * mapScene(p + e.yxy).x +
        e.xxx * mapScene(p + e.xxx).x
      );
    }

    void main() {
      vec2 uv = vUv;
      uv.x *= uRes.x / max(1.0, uRes.y);

      float camZ = (uOrbitCount > 0.5) ? 4.35 : 3.95;
      vec3 ro = vec3(0.0, 0.04, camZ);
      vec3 rd = normalize(vec3(uv, -2.55));

      float t = 0.0;
      float hitMat = -1.0;
      for (int i = 0; i < 68; i++) {
        vec3 pos = ro + rd * t;
        vec2 h = mapScene(pos);
        if (h.x < 0.0025) {
          hitMat = h.y;
          break;
        }
        t += h.x;
        if (t > 9.0) break;
      }

      if (hitMat < 0.0) {
        // Subtle soft shadow glow beneath droplet
        float sh = smoothstep(0.55, 0.0, length(vec2(uv.x * 1.15, (uv.y + 0.72) * 3.8)));
        float sa = sh * 0.14;
        gl_FragColor = vec4(uPrimary * 0.25 * sa, sa);
        return;
      }

      vec3 p = ro + rd * t;
      vec3 n = calcNormal(p);
      vec3 v = normalize(ro - p);

      vec3 lKey = normalize(vec3(0.55, 0.78, 0.85));
      vec3 lRim = normalize(vec3(-0.75, 0.45, -0.55));
      vec3 lFill = normalize(vec3(-0.50, -0.45, 0.75));

      float diffKey = max(dot(n, lKey), 0.0);
      float diffFill = max(dot(n, lFill), 0.0);
      float rim = pow(1.0 - max(dot(n, v), 0.0), 2.6);
      float spec1 = pow(max(dot(reflect(-lKey, n), v), 0.0), 56.0);
      float spec2 = pow(max(dot(reflect(-lRim, n), v), 0.0), 24.0);

      vec3 col = vec3(0.0);
      float alpha = 1.0;

      if (hitMat < 1.5) {
        // Droplet Body with 4 signature OpenSUI 3D materials
        vec3 lp = applyBodyTransform(p);
        float coreDist = length(lp - vec3(0.0, -0.10, 0.0));
        float innerGlow = exp(-coreDist * coreDist * 3.4);

        if (uMaterial < 0.5) {
          // 0: Aqua Glass (translucent water + inner luminous core + glass specular)
          vec3 waterBase = mix(uPrimary * 0.88, uCore * 1.12, innerGlow * 0.72 + diffKey * 0.35);
          col = waterBase * (0.58 + 0.55 * diffKey + 0.22 * diffFill);
          col += uCore * rim * 0.72;
          col += vec3(1.0) * (spec1 * 0.95 + spec2 * 0.28);
          col += vec3(0.75, 0.94, 1.0) * smoothstep(-0.2, -0.85, n.y) * 0.22;
          alpha = mix(0.84, 0.98, clamp(rim * 0.85 + spec1, 0.0, 1.0));
        } else if (uMaterial < 1.5) {
          // 1: Jelly Slime (vibrant bouncy translucent gel + warm SSS)
          float sss = pow(clamp(dot(v, -lKey) * 0.5 + 0.5, 0.0, 1.0), 2.0) * 0.35 + innerGlow * 0.55;
          col = mix(uPrimary, uCore * 1.18, sss) * (0.64 + 0.48 * diffKey + 0.24 * diffFill);
          col += uCore * rim * 0.55;
          col += vec3(1.0) * pow(max(dot(reflect(-lKey, n), v), 0.0), 34.0) * 0.82;
          alpha = mix(0.82, 0.96, clamp(rim * 0.75 + spec1, 0.0, 1.0));
        } else if (uMaterial < 2.5) {
          // 2: Plush Felt (cozy soft velvet matte wrap lighting + fuzzy rim)
          float wrap = max(0.0, (dot(n, lKey) + 0.45) / 1.45);
          float fuzz = pow(1.0 - max(dot(n, v), 0.0), 1.8);
          col = mix(uPrimary * 0.72, uPrimary * 1.08, wrap) + uCore * fuzz * 0.38;
          col += vec3(1.0, 0.96, 0.98) * diffFill * 0.14;
          alpha = 1.0;
        } else {
          // 3: Cyber Mercury (liquid chrome studio reflection)
          vec3 r = reflect(-v, n);
          float envBand = smoothstep(-0.35, 0.55, r.y);
          vec3 skyEnv = mix(uPrimary * 0.45, mix(vec3(0.92, 0.97, 1.0), uCore, 0.35), envBand);
          float studioStripe = smoothstep(0.65, 0.92, sin(r.x * 3.5 + r.y * 2.2));
          col = skyEnv * (0.75 + 0.4 * diffKey) + vec3(1.0) * (studioStripe * 0.45 + spec1 * 1.15);
          col += uPrimary * rim * 0.55;
          alpha = 1.0;
        }
      } else if (hitMat < 2.5) {
        // Glossy 3D Eye
        col = vec3(0.06, 0.10, 0.18) + vec3(0.85, 0.93, 1.0) * spec1 * 0.65;
      } else if (hitMat < 3.5) {
        // Pure white eye catchlight sparkle
        col = vec3(1.0);
      } else if (hitMat < 4.5) {
        // Warm rosy cheek blush
        col = mix(vec3(1.0, 0.54, 0.64), vec3(1.0, 0.76, 0.82), diffKey * 0.5) + uCore * rim * 0.2;
        alpha = 0.85;
      } else if (hitMat < 5.5) {
        // Cute mouth
        col = vec3(0.11, 0.17, 0.28) + vec3(0.4) * spec1 * 0.3;
      } else if (hitMat < 6.5) {
        // Leaf sprout accessory
        col = mix(vec3(0.16, 0.56, 0.35), vec3(0.36, 0.84, 0.56), diffKey * 0.8 + 0.2) + vec3(0.7, 1.0, 0.8) * spec2 * 0.4;
      } else if (hitMat < 7.5) {
        // Glasses frame / Headphones
        col = vec3(0.14, 0.19, 0.28) * (0.65 + 0.6 * diffKey) + vec3(0.9) * spec1 * 0.7 + uCore * rim * 0.3;
      } else {
        // Orbital 3D mini-droplets
        vec3 oc = (hitMat < 8.5) ? uOrbit0 : ((hitMat < 9.5) ? uOrbit1 : uOrbit2);
        col = oc * (0.65 + 0.55 * diffKey) + vec3(1.0) * spec1 * 0.9 + oc * rim * 0.6;
        alpha = 0.94;
      }

      // Gentle gamma/filmic lift for crisp iOS display vibrancy
      col = clamp(col, 0.0, 1.0);
      gl_FragColor = vec4(col * alpha, alpha);
    }
  \`;

  function compile(type, src) {
    const sh = gl.createShader(type);
    gl.shaderSource(sh, src);
    gl.compileShader(sh);
    if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) {
      return null;
    }
    return sh;
  }

  const vs = compile(gl.VERTEX_SHADER, vsSrc);
  const fs = compile(gl.FRAGMENT_SHADER, fsSrc);
  if (!vs || !fs) {
    post('error');
    return;
  }
  const prog = gl.createProgram();
  gl.attachShader(prog, vs);
  gl.attachShader(prog, fs);
  gl.linkProgram(prog);
  if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
    post('error');
    return;
  }
  gl.useProgram(prog);

  const buf = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, buf);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 1,-1, -1,1, -1,1, 1,-1, 1,1]), gl.STATIC_DRAW);
  const aPos = gl.getAttribLocation(prog, 'aPos');
  gl.enableVertexAttribArray(aPos);
  gl.vertexAttribPointer(aPos, 2, gl.FLOAT, false, 0, 0);

  const u = {
    res: gl.getUniformLocation(prog, 'uRes'),
    time: gl.getUniformLocation(prog, 'uTime'),
    primary: gl.getUniformLocation(prog, 'uPrimary'),
    core: gl.getUniformLocation(prog, 'uCore'),
    shape: gl.getUniformLocation(prog, 'uShape'),
    material: gl.getUniformLocation(prog, 'uMaterial'),
    accessory: gl.getUniformLocation(prog, 'uAccessory'),
    status: gl.getUniformLocation(prog, 'uStatus'),
    rot: gl.getUniformLocation(prog, 'uRot'),
    poke: gl.getUniformLocation(prog, 'uPoke'),
    orbitCount: gl.getUniformLocation(prog, 'uOrbitCount'),
    orbit0: gl.getUniformLocation(prog, 'uOrbit0'),
    orbit1: gl.getUniformLocation(prog, 'uOrbit1'),
    orbit2: gl.getUniformLocation(prog, 'uOrbit2'),
  };

  let rotX = 0, rotY = 0, velX = 0;
  let poke = 0, pokeVel = 0;
  let dragging = false, moved = false, startX = 0, startY = 0, baseRotX = 0, baseRotY = 0;

  canvas.addEventListener('pointerdown', (e) => {
    if (!S.interactive) return;
    dragging = true;
    moved = false;
    startX = e.clientX;
    startY = e.clientY;
    baseRotX = rotX;
    baseRotY = rotY;
    velX = 0;
    try { canvas.setPointerCapture(e.pointerId); } catch (_) {}
  });
  canvas.addEventListener('pointermove', (e) => {
    if (!dragging || !S.interactive) return;
    const dx = e.clientX - startX;
    const dy = e.clientY - startY;
    if (Math.abs(dx) > 4 || Math.abs(dy) > 4) moved = true;
    const nextX = baseRotX + dx * 0.016;
    velX = (nextX - rotX) * 0.85;
    rotX = nextX;
    rotY = Math.max(-0.65, Math.min(0.65, baseRotY + dy * 0.011));
  });
  const endDrag = () => {
    if (!dragging) return;
    dragging = false;
    if (!moved) {
      pokeVel = 6.2;
      post('poke');
    }
  };
  canvas.addEventListener('pointerup', endDrag);
  canvas.addEventListener('pointercancel', endDrag);

  window.__SUI_UPDATE = function(next) {
    if (!next) return;
    S = next;
    pokeVel = Math.max(pokeVel, 2.2);
  };

  let readySent = false;
  let lastT = performance.now();
  let elapsed = 0;

  function resize() {
    const dpr = Math.min(window.devicePixelRatio || 2, 2.5);
    const w = Math.max(1, Math.round(canvas.clientWidth * dpr));
    const h = Math.max(1, Math.round(canvas.clientHeight * dpr));
    if (canvas.width !== w || canvas.height !== h) {
      canvas.width = w;
      canvas.height = h;
    }
    gl.viewport(0, 0, canvas.width, canvas.height);
  }

  function frame(now) {
    requestAnimationFrame(frame);
    const dt = Math.min(0.05, Math.max(0.001, (now - lastT) / 1000));
    lastT = now;
    elapsed += dt;

    // Spring physics for tap-to-poke squish
    const stiff = S.material === 1 ? 130 : 175;
    const damp = S.material === 1 ? 8.5 : 13.0;
    const acc = -stiff * poke - damp * pokeVel;
    pokeVel += acc * dt;
    poke += pokeVel * dt;

    if (!dragging && Math.abs(velX) > 0.0005) {
      rotX += velX;
      velX *= Math.pow(0.08, dt);
    }

    resize();
    gl.clearColor(0, 0, 0, 0);
    gl.clear(gl.COLOR_BUFFER_BIT);

    gl.uniform2f(u.res, canvas.width, canvas.height);
    gl.uniform1f(u.time, elapsed);
    gl.uniform3fv(u.primary, S.primary);
    gl.uniform3fv(u.core, S.core);
    gl.uniform1f(u.shape, S.shape);
    gl.uniform1f(u.material, S.material);
    gl.uniform1f(u.accessory, S.accessory);
    gl.uniform1f(u.status, S.status);
    gl.uniform2f(u.rot, rotX, rotY);
    gl.uniform1f(u.poke, poke);
    const oc = S.orbits ? S.orbits.length : 0;
    gl.uniform1f(u.orbitCount, oc);
    gl.uniform3fv(u.orbit0, (S.orbits && S.orbits[0]) || [0.26, 0.76, 0.93]);
    gl.uniform3fv(u.orbit1, (S.orbits && S.orbits[1]) || [0.55, 0.45, 0.91]);
    gl.uniform3fv(u.orbit2, (S.orbits && S.orbits[2]) || [0.22, 0.70, 0.48]);

    gl.drawArrays(gl.TRIANGLES, 0, 6);

    if (!readySent) {
      readySent = true;
      post('ready');
    }
  }
  requestAnimationFrame(frame);
})();
</script>
</body>
</html>`;
}

export function SuiDroplet3D({
  droplet,
  status = 'IDLE',
  size = 120,
  orbitColors = [],
  interactive = false,
  onPress,
}: SuiDroplet3DProps): React.JSX.Element {
  const [ready, setReady] = useState(false);
  const [failed, setFailed] = useState(false);
  const webViewRef = useRef<DomWebViewRef>(null);

  const payload = useMemo(
    () => buildStatePayload(droplet, status, orbitColors, interactive),
    [
      droplet.primaryColor,
      droplet.coreColor,
      droplet.shape,
      droplet.material,
      droplet.accessory,
      status,
      orbitColors.join(','),
      interactive,
    ],
  );

  const initialPayloadRef = useRef(payload);
  // Build HTML once on mount; subsequent prop changes stream live via injectJavaScript
  const initialSource = useMemo(() => {
    const html = buildDropletHtml(initialPayloadRef.current);
    return { uri: `data:text/html;charset=utf-8,${encodeURIComponent(html)}` };
  }, []);

  useEffect(() => {
    if (!ready || failed) return;
    webViewRef.current?.injectJavaScript(
      `window.__SUI_UPDATE && window.__SUI_UPDATE(${JSON.stringify(payload)}); true;`,
    );
  }, [failed, payload, ready]);

  return (
    <View style={[styles.container, { width: size, height: size }]}>
      {(!ready || failed) && (
        <View style={[StyleSheet.absoluteFill, styles.fallback]} pointerEvents="none">
          <SuiDropletAvatar
            droplet={droplet}
            status={status}
            size={Math.round(size * 0.86)}
            orbitColors={orbitColors}
          />
        </View>
      )}
      {!failed && (
        <DomWebView
          ref={webViewRef}
          source={initialSource}
          style={[styles.webview, { width: size, height: size, opacity: ready ? 1 : 0.01 }]}
          containerStyle={[styles.webview, { width: size, height: size }]}
          scrollEnabled={false}
          bounces={false}
          showsHorizontalScrollIndicator={false}
          showsVerticalScrollIndicator={false}
          automaticallyAdjustContentInsets={false}
          contentInsetAdjustmentBehavior="never"
          onMessage={(event) => {
            const msg = event.nativeEvent.data;
            if (msg === 'ready') {
              setReady(true);
              setFailed(false);
            } else if (msg === 'error') {
              setFailed(true);
            } else if (msg === 'poke') {
              void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Light);
              onPress?.();
            }
          }}
        />
      )}
    </View>
  );
}

const styles = StyleSheet.create({
  container: {
    alignItems: 'center',
    justifyContent: 'center',
    overflow: 'hidden',
  },
  fallback: {
    alignItems: 'center',
    justifyContent: 'center',
  },
  webview: {
    backgroundColor: 'transparent',
  },
});
