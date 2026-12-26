import { fireEvent, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { useWorkspace } from '../../state/workspace';
import { installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { FolderPicker, type PickedFolder } from './FolderPicker';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
  daemon.establishSession();
});

function LiveFolderPicker({
  initialPath,
  onPick,
}: {
  initialPath: string;
  onPick: (folder: PickedFolder) => void;
}) {
  const { state } = useWorkspace();
  if (state.connectionMode !== 'live') return null;
  return <FolderPicker initialPath={initialPath} onPick={onPick} />;
}

describe('FolderPicker mobile-first navigation', () => {
  it('opens a subfolder on a single tap via its explicit Open button', async () => {
    const onPick = vi.fn<(folder: PickedFolder) => void>();
    const harness = renderWithWorkspace(<LiveFolderPicker initialPath="/repo" onPick={onPick} />);
    await harness.ready('live');

    const openBtn = await screen.findByRole('button', { name: 'Open service-api' });
    const listbox = screen.getByRole('listbox', { name: 'Folders' });
    expect(listbox.contains(openBtn)).toBe(false);
    fireEvent.click(openBtn);

    await waitFor(() => expect(screen.getByRole('button', { name: 'Use “service-api”' })).toBeTruthy());
    expect(onPick).not.toHaveBeenCalled();
    expect(daemon.callsTo('POST', '/api/fs/browse').at(-1)?.body).toMatchObject({ path: '/repo/service-api' });
  });

  it('picks a detected repository chip in one tap', async () => {
    daemon.on('POST /api/fs/discover-projects', () => json({
      host_label: 'macbook-pro',
      roots_scanned: ['~'],
      truncated: false,
      candidates: [
        {
          name: 'opensui',
          path: '/home/dev/code/opensui',
          display_path: '~/code/opensui',
          git_branch: 'main',
          last_activity_at: '2026-12-26T00:00:00.000Z',
          existing_project_id: null,
        },
      ],
    }));
    const onPick = vi.fn<(folder: PickedFolder) => void>();
    const harness = renderWithWorkspace(<LiveFolderPicker initialPath="/repo" onPick={onPick} />);
    await harness.ready('live');

    const chip = await screen.findByRole('button', { name: /opensui/ });
    fireEvent.click(chip);

    expect(onPick).toHaveBeenCalledTimes(1);
    expect(onPick.mock.calls[0][0]).toMatchObject({
      path: '/home/dev/code/opensui',
      name: 'opensui',
      isGitRepo: true,
      gitBranch: 'main',
      hostLabel: 'macbook-pro',
    });
  });
});
