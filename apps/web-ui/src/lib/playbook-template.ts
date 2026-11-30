/**
 * Default PLAYBOOK.md for the "Create playbook" form.
 *
 * `opensui-missions` (`PlaybookIr::from_markdown`) only accepts a playbook that carries a fenced
 * `json opensui-pir` block. Edge ports must exist on both nodes and share a port type, the graph
 * must be acyclic, and no node may sit below `minimum_sandbox_tier`.
 */

export function buildPlaybookIr(slug: string) {
  return {
    id: slug,
    version: '1',
    inputs: [{ name: 'pr_ref', input_type: 'string', required: true }],
    policies: { minimum_sandbox_tier: 1, secret_scopes: [] as string[] },
    nodes: {
      review: {
        id: 'review',
        kind: { type: 'cross_model_review', config: { fresh_context: true, different_provider_required: true } },
        output_ports: [{ name: 'findings', port_type: 'report' }],
        sandbox_tier: 1,
      },
      verify: {
        id: 'verify',
        kind: { type: 'closed_loop_verify', config: { commands: [] as string[], max_rounds: 3 } },
        input_ports: [{ name: 'findings', port_type: 'report' }],
        output_ports: [{ name: 'evidence', port_type: 'report' }],
        sandbox_tier: 1,
      },
      approve: {
        id: 'approve',
        kind: { type: 'human_gate', config: { card: 'diff_review' } },
        input_ports: [{ name: 'evidence', port_type: 'report' }],
      },
    },
    edges: [
      { from_node: 'review', from_port: 'findings', to_node: 'verify', to_port: 'findings' },
      { from_node: 'verify', from_port: 'evidence', to_node: 'approve', to_port: 'evidence' },
    ],
  };
}

export function buildPlaybookMarkdown(slug: string, title: string): string {
  // The daemon builds the description from the first TWO prose lines. With only one, it would pick
  // up the opening `{` of the JSON block, so keep two sentences ahead of it.
  return [
    `# Playbook: ${title}`,
    '',
    'A fresh cross-model review, then verification once you add its commands.',
    'A human approval gate comes last, so nothing ships without you.',
    '',
    '## Canonical OpenSUI PIR',
    '',
    '```json opensui-pir',
    JSON.stringify(buildPlaybookIr(slug), null, 2),
    '```',
    '',
  ].join('\n');
}
