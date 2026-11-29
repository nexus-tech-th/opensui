import { describe, expect, it } from 'vitest';
import { hashForRoute, parseHashRoute } from './router';

describe('hash deep links', () => {
  it('parses chat agent and thread deep links', () => {
    expect(parseHashRoute('#/chat/agent%201/thread%202')).toEqual({ view: 'home', agentId: 'agent 1', threadId: 'thread 2' });
    expect(parseHashRoute('#/chat')).toEqual({ view: 'home', agentId: undefined, threadId: undefined });
  });

  it('parses every named workspace view', () => {
    expect(parseHashRoute('#/needs-you').view).toBe('attention');
    expect(parseHashRoute('#/projects').view).toBe('projects');
    expect(parseHashRoute('#/apps').view).toBe('apps');
    expect(parseHashRoute('#/applications').view).toBe('apps');
    expect(parseHashRoute('#/missions/mission%201')).toEqual({ view: 'missions', missionId: 'mission 1' });
    expect(parseHashRoute('#/quota').view).toBe('quota');
    expect(parseHashRoute('#/studio/agent%201')).toEqual({ view: 'home', studioAgentId: 'agent 1' });
    expect(parseHashRoute('#/connect').view).toBe('connect');
    expect(parseHashRoute('#/settings').view).toBe('settings');
    expect(parseHashRoute('#/settings/channels')).toEqual({ view: 'settings', settingsCategory: 'channels' });
    expect(parseHashRoute('#/settings/channels/line-oa-channels')).toEqual({
      view: 'settings',
      settingsCategory: 'channels',
      settingsAnchor: 'line-oa-channels',
    });
    expect(parseHashRoute('#line-oa-channels')).toEqual({
      view: 'settings',
      settingsCategory: 'channels',
      settingsAnchor: 'line-oa-channels',
    });
    expect(parseHashRoute('#/desk-pet').deskPet).toBe(true);
  });

  it('formats refresh-safe hashes with escaped identifiers', () => {
    expect(hashForRoute({ view: 'home', agentId: 'agent 1', threadId: 'thread/2' })).toBe('#/chat/agent%201/thread%2F2');
    expect(hashForRoute({ view: 'attention' })).toBe('#/needs-you');
    expect(hashForRoute({ view: 'projects' })).toBe('#/projects');
    expect(hashForRoute({ view: 'apps' })).toBe('#/apps');
    expect(hashForRoute({ view: 'playbooks' })).toBe('#/playbooks');
    expect(hashForRoute({ view: 'missions', missionId: 'm 1' })).toBe('#/missions/m%201');
    expect(hashForRoute({ view: 'home', studioAgentId: null })).toBe('#/studio');
    expect(hashForRoute({ view: 'settings', settingsCategory: 'providers' })).toBe('#/settings');
    expect(hashForRoute({ view: 'settings', settingsCategory: 'channels' })).toBe('#/settings/channels');
    expect(hashForRoute({ view: 'settings', settingsCategory: 'channels', settingsAnchor: 'line-oa-channels' })).toBe('#/settings/channels/line-oa-channels');
  });

  it('falls back to chat for malformed or unknown hashes', () => {
    expect(parseHashRoute('#/definitely-not-a-view').view).toBe('home');
    expect(parseHashRoute('').view).toBe('home');
  });
});
