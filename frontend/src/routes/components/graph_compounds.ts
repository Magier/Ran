import type cytoscape from 'cytoscape';
import type { Node } from '#lib/api/index.js';

export const COLLAPSED_NODE_CLASS = 'cy-expand-collapse-collapsed-node';
export const COLLAPSED_NODES = '.' + COLLAPSED_NODE_CLASS;

export function ancestorChain(id: string, parentOf: (id: string) => string | undefined) {
	const seen = new Set([id]);
	const ancestors: string[] = [];
	for (let parent = parentOf(id); parent && !seen.has(parent); parent = parentOf(parent)) {
		seen.add(parent);
		ancestors.push(parent);
	}
	return ancestors;
}

type Parents = ReadonlyMap<string, string | undefined>;

// A reparented child must leave its old plugin-owned collection before its
// ID can be reused. Keep the new path open if it contains a compromised node.
export function prepareCompounds(
	cy: cytoscape.Core,
	api: Pick<cytoscape.ExpandCollapseApi, 'expand'> | null,
	nodes: Node[],
	previous: Parents,
	renamed: ReadonlyMap<string, string>
) {
	const parents = new Map(nodes.map((n) => [n.id, n.parent]));
	const collapse = new Set<string>();
	const reveal = new Set<string>();
	const release = new Set<string>();
	for (const node of nodes) {
		const oldId = renamed.get(node.id) ?? node.id;
		if (!previous.has(oldId) || previous.get(oldId) === node.parent) continue;
		for (const id of ancestorChain(oldId, (id) => previous.get(id))) release.add(id);
		if (node.compromised)
			for (const id of ancestorChain(node.id, (id) => parents.get(id))) reveal.add(id);
	}

	const containers = new Set(parents.values());
	const initial = previous.size === 0;
	if (api) {
		const pending = cy.nodes(COLLAPSED_NODES).toArray();
		for (const node of pending) {
			const id = node.id();
			if (!initial && containers.has(id) && !release.has(id) && !reveal.has(id)) continue;
			api.expand(node);
			if (!initial && containers.has(id) && !reveal.has(id)) collapse.add(id);
			pending.push(...node.descendants().nodes(COLLAPSED_NODES).toArray());
		}
	}
	return { parents, collapse, reveal, changed: !!api && (release.size > 0 || reveal.size > 0) };
}
